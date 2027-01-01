//! The typing contract: what happens on the keystroke that pushes a line past
//! the column.
//!
//! Auto-wrap is the feature that runs while someone types, so its guarantees
//! are pinned here rather than left to the fuzzer's generated input: when the
//! wrap happens, what it may touch, where the cursor lands, and what never
//! triggers it. The document the engine sees is always the *post-insertion*
//! one: the editor applies the keystroke first and reports the change with the
//! text already in place, at the position the insertion started at.
use rewrap_core::{
    auto_wrap_candidate, maybe_auto_wrap, maybe_auto_wrap_window, File, Position, Settings,
};

fn settings(column: i32) -> Settings {
    Settings {
        column,
        tab_width: 4,
        ..Default::default()
    }
}

fn wrap(
    language: &str,
    path: &str,
    column: i32,
    inserted: &str,
    at: Position,
    lines: &[&str],
) -> rewrap_core::Edit {
    let file = File {
        language: language.into(),
        path: path.into(),
    };
    maybe_auto_wrap(&file, &settings(column), inserted, at, lines)
}

fn cursor(line: usize, character: usize) -> Position {
    Position { line, character }
}

/// The cursor the edit asks for, in `(line, character)` form.
fn caret(edit: &rewrap_core::Edit) -> (usize, usize) {
    let selection = edit
        .selections
        .as_ref()
        .and_then(|s| s.first())
        .unwrap_or_else(|| panic!("auto-wrap must place the cursor: {edit:?}"));
    (selection.active.line, selection.active.character)
}

/// The document after the edit, the way the editor would hold it.
fn applied(edit: &rewrap_core::Edit, lines: &[&str]) -> Vec<String> {
    assert!(
        edit.end_line >= edit.start_line,
        "an empty edit must have no lines: {edit:?}"
    );
    let mut out: Vec<String> = lines[..edit.start_line]
        .iter()
        .map(|l| (*l).to_string())
        .collect();
    out.extend(edit.lines.iter().cloned());
    out.extend(lines[edit.end_line + 1..].iter().map(|l| (*l).to_string()));
    out
}

mod triggering {
    use super::*;

    /// A space that pushes a line comment past the column wraps the comment.
    #[test]
    fn a_space_past_the_column_wraps() {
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
    }

    /// A line that is not past the column does not wrap, whatever was typed.
    #[test]
    fn a_line_under_the_column_does_not_wrap() {
        let body = "// alpha beta gamma delta";
        let typed = format!("{body} ");
        assert!(wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(0, body.chars().count()),
            &[&typed]
        )
        .is_empty());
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
        // Enter carrying the editor's comment continuation is Enter; Enter
        // carrying anything else is a paste.
        assert!(
            wrap("rust", "x.rs", 30, "\n// x", at, &[body, "// x"]).is_empty(),
            "an insertion with text after the marker wrapped"
        );
    }

    /// A column of 0 is the unwrap configuration and never auto-wraps.
    #[test]
    fn an_unwrap_configuration_never_auto_wraps() {
        let body = "// alpha beta gamma delta epsilon zeta eta theta";
        assert!(wrap(
            "rust",
            "x.rs",
            0,
            " ",
            cursor(0, body.chars().count()),
            &[body]
        )
        .is_empty());
    }

    /// The cheap gate agrees with the full answer on the same keystroke.
    #[test]
    fn the_candidate_check_is_the_full_answer_minus_the_document() {
        let file = File {
            language: "rust".into(),
            path: "x.rs".into(),
        };
        let long = "// alpha beta gamma delta epsilon ";
        let short = "// alpha beta ";
        assert!(auto_wrap_candidate(
            &file,
            &settings(30),
            " ",
            long.len() - 1,
            long
        ));
        assert!(!auto_wrap_candidate(
            &file,
            &settings(30),
            " ",
            short.len() - 1,
            short
        ));
        assert!(!auto_wrap_candidate(
            &file,
            &settings(30),
            "x",
            long.len(),
            long
        ));
        assert!(!auto_wrap_candidate(
            &file,
            &settings(30),
            "  ",
            long.len(),
            long
        ));
        assert!(!auto_wrap_candidate(
            &file,
            &settings(0),
            " ",
            long.len() - 1,
            long
        ));
        // Enter: the column is where the split happened.
        assert!(auto_wrap_candidate(
            &file,
            &settings(30),
            "\n",
            long.len(),
            long
        ));
        assert!(auto_wrap_candidate(
            &file,
            &settings(30),
            "\n// ",
            long.len(),
            long
        ));
    }
}

mod scope {
    use super::*;

    /// Only the typed line changes: a break the user put in on purpose, on
    /// the line above, stays exactly where they put it.
    #[test]
    fn the_line_above_is_never_reflowed() {
        let lines = [
            "// alpha beta gamma delta epsilon zeta eta theta",
            "// iota kappa lambda",
        ];
        let edit = wrap(
            "rust",
            "x.rs",
            40,
            " ",
            cursor(1, lines[1].chars().count()),
            &lines,
        );
        // 24 columns: under the column, nothing to do.
        assert!(edit.is_empty());
        let lines = [
            "// alpha beta gamma delta epsilon zeta eta theta",
            "// iota kappa lambda mu nu xi omicron pi rho",
        ];
        let edit = wrap(
            "rust",
            "x.rs",
            40,
            " ",
            cursor(1, lines[1].chars().count()),
            &lines,
        );
        assert!(!edit.is_empty());
        assert_eq!(
            (edit.start_line, edit.end_line),
            (1, 1),
            "only the typed line"
        );
        let after = applied(&edit, &lines);
        assert_eq!(after[0], lines[0], "the line above was reflowed");
        assert!(after[1].starts_with("// iota kappa lambda mu nu xi"));
        assert!(after[2].starts_with("// "));
    }

    /// The line below moves down untouched -- code included.
    #[test]
    fn the_lines_below_only_move() {
        let lines = [
            "// alpha beta gamma delta epsilon zeta eta theta",
            "fn main() {}",
        ];
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(0, lines[0].chars().count()),
            &lines,
        );
        assert_eq!((edit.start_line, edit.end_line), (0, 0));
        let after = applied(&edit, &lines);
        assert_eq!(after.last().map(String::as_str), Some("fn main() {}"));
        assert!(after[..2].iter().all(|line| line.starts_with("//")));
    }

    /// A line the parser freezes is never typed into, however long it gets:
    /// code, a trailing comment after code, a fenced block, a table.
    #[test]
    fn frozen_lines_stay_frozen() {
        let code = "let alpha_beta_gamma_delta_epsilon_zeta_eta_theta = 1;";
        assert!(wrap("rust", "x.rs", 30, " ", cursor(0, 51), &[code]).is_empty());
        let trailing = "let x = 1; // alpha beta gamma delta epsilon zeta eta";
        assert!(wrap("rust", "x.rs", 30, " ", cursor(0, 50), &[trailing]).is_empty());
        let fenced = [
            "```",
            "alpha beta gamma delta epsilon zeta eta theta",
            "```",
        ];
        assert!(wrap("markdown", "x.md", 30, " ", cursor(1, 45), &fenced).is_empty());
        let table = ["| alpha | beta |", "| --- | --- |"];
        assert!(wrap("markdown", "x.md", 10, " ", cursor(0, 16), &table).is_empty());
        // A heading is a line the user may grow past the column; it is not
        // prose to be broken.
        assert!(wrap(
            "markdown",
            "x.md",
            20,
            " ",
            cursor(0, 30),
            &["# alpha beta gamma delta epsilon"]
        )
        .is_empty());
    }

    /// A closing marker that shared the typed line is re-emitted after the
    /// wrapped text, and the opening line above is left alone.
    #[test]
    fn a_closing_marker_on_the_typed_line_follows_the_text() {
        let lines = ["/**", " * alpha beta gamma delta epsilon zeta */"];
        let edit = wrap("typescript", "x.ts", 30, " ", cursor(1, 35), &lines);
        assert!(!edit.is_empty(), "typing on the closing line did nothing");
        assert_eq!((edit.start_line, edit.end_line), (1, 1));
        assert_eq!(
            edit.lines,
            vec![" * alpha beta gamma delta", " * epsilon zeta */"]
        );
        let after = applied(&edit, &lines);
        assert_eq!(after[0], "/**");
        assert!(after.last().unwrap().trim_end().ends_with("*/"));
    }

    /// Code after the closing marker on the typed line survives the wrap:
    /// reflowing the comment must not eat what was written after it.
    #[test]
    fn code_after_a_closing_marker_on_the_typed_line_survives() {
        let line = " * alpha beta gamma delta epsilon zeta */ int x = 1;";
        let lines = ["/**", line];
        let edit = wrap("typescript", "x.ts", 30, " ", cursor(1, 40), &lines);
        assert!(!edit.is_empty(), "typing on the closing line did nothing");
        assert_eq!((edit.start_line, edit.end_line), (1, 1));
        assert_eq!(
            edit.lines,
            vec![" * alpha beta gamma delta", " * epsilon zeta */ int x = 1;"]
        );
    }

    /// A block far longer than the window an editor passes is still found
    /// when the whole document is given: the typed line takes its prefix
    /// from the run it is in, whether that run is three lines or seven
    /// hundred.
    #[test]
    fn a_block_longer_than_the_window_is_still_found() {
        let mut lines: Vec<String> = (0..700).map(|i| format!("// fill line {i}")).collect();
        lines.push("// - alpha beta gamma delta epsilon zeta eta theta ".to_string());
        lines.push("fn main() {}".to_string());
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let at = 700;
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(at, lines[at].len() - 1),
            &refs,
        );
        assert!(!edit.is_empty());
        assert_eq!((edit.start_line, edit.end_line), (at, at));
        // A list item's continuation lines up under its text.
        assert_eq!(
            edit.lines,
            vec![
                "// - alpha beta gamma delta",
                "//   epsilon zeta eta theta "
            ]
        );
        assert_eq!(applied(&edit, &refs)[at + 2], "fn main() {}");
    }

    /// The windowed entry point answers from the window when the typed
    /// line's block lies inside it, and says so when it does not.
    #[test]
    fn the_windowed_entry_point_knows_when_it_needs_more_lines() {
        let file = File {
            language: "rust".into(),
            path: "x.rs".into(),
        };
        let typed = "// alpha beta gamma delta epsilon zeta eta theta ";
        let mut lines: Vec<String> = (0..1000).map(|i| format!("// fill line {i}")).collect();
        lines[500] = typed.to_string();
        let at = cursor(100, typed.len() - 1);
        // A window that cuts the run on both sides: the block may continue
        // past either edge, so the window cannot answer.
        {
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            assert!(maybe_auto_wrap_window(
                &file,
                &settings(30),
                " ",
                at,
                &refs[400..600],
                400,
                refs.len()
            )
            .is_none());
            // The run ends at the document: the whole document always answers.
            let edit = maybe_auto_wrap_window(
                &file,
                &settings(30),
                " ",
                cursor(500, typed.len() - 1),
                &refs,
                0,
                refs.len(),
            )
            .expect("the whole document always answers");
            assert_eq!((edit.start_line, edit.end_line), (500, 500));
        }
        // A block bounded inside the window: the window is enough.
        lines[499] = String::new();
        lines[501] = "fn main() {}".to_string();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let edit = maybe_auto_wrap_window(
            &file,
            &settings(30),
            " ",
            at,
            &refs[400..600],
            400,
            refs.len(),
        )
        .expect("the block is inside the window");
        assert_eq!(
            edit.lines,
            vec!["// alpha beta gamma delta", "// epsilon zeta eta theta "]
        );
        // The edit and the cursor are in the document's own line numbers, not
        // the window's: an edit applied at window-relative line 100 would
        // rewrite line 100 of the file and throw the caret there.
        assert_eq!((edit.start_line, edit.end_line), (500, 500));
        let caret = edit
            .selections
            .as_ref()
            .and_then(|s| s.first())
            .expect("auto-wrap places the cursor");
        assert_eq!(
            (caret.active.line, caret.active.character),
            (501, "// epsilon zeta eta theta ".len()),
            "the cursor must land on the wrapped document line"
        );
        // A short line, or not a keystroke: no edit, and no need for more.
        assert!(maybe_auto_wrap_window(
            &file,
            &settings(30),
            " ",
            cursor(100, 4),
            &refs[400..600],
            400,
            refs.len()
        )
        .is_none());
        assert!(maybe_auto_wrap_window(
            &file,
            &settings(30),
            "x",
            cursor(100, 4),
            &refs[400..600],
            400,
            refs.len()
        )
        .is_none());
    }

    /// The wrap typing gives is the wrap the command gives that line, so the
    /// two never disagree about a paragraph's shape: here a hanging indent.
    #[test]
    fn typing_agrees_with_the_wrap_command() {
        let lines = [
            "# 2. maybe_auto_wrap has no",
            "#    automated tests at all. I",
        ];
        let typed = "#    automated tests at all. I checked: zero tests and something ";
        let edit = wrap(
            "python",
            "x.py",
            34,
            " ",
            cursor(1, typed.len() - 1),
            &[lines[0], typed],
        );
        assert!(!edit.is_empty());
        assert_eq!((edit.start_line, edit.end_line), (1, 1));
        for line in &edit.lines {
            assert!(line.starts_with("#    "), "hanging indent lost: {line:?}");
        }
        assert!(edit.lines[0].starts_with("#    automated"));
    }
}

mod cursor_tracking {
    use super::*;

    /// The cursor ends up after the word it pushed down -- at the end of the
    /// wrapped text, not stranded on the shortened first line.
    #[test]
    fn the_cursor_follows_the_wrapped_text() {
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
        let last = &edit.lines[edit.lines.len() - 1];
        assert_eq!(
            caret(&edit),
            (
                edit.lines.len() - 1,
                last.chars().map(char::len_utf16).sum()
            ),
            "cursor is not at the end of the wrapped text: {edit:?}"
        );
    }

    /// Enter past the column wraps the line and the cursor goes to the new
    /// line -- *below* the text that was pushed down -- where the next
    /// character would have gone without the wrap.
    #[test]
    fn enter_wraps_and_the_cursor_follows_the_newline() {
        let body = "// alpha beta gamma delta epsilon zeta eta theta";
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            "\n",
            cursor(0, body.chars().count()),
            &[body, ""],
        );
        assert!(!edit.is_empty());
        assert_eq!(edit.lines.len(), 2);
        assert_eq!(
            caret(&edit).0,
            2,
            "cursor did not follow Enter onto the new line: {edit:?}"
        );
        assert_eq!(caret(&edit).1, 0);
    }

    /// Enter with the editor's comment continuation (`\n// `) is still Enter:
    /// the editor writes the next line's marker itself, and that must not
    /// turn the keystroke into a paste.
    #[test]
    fn enter_with_a_comment_continuation_wraps_too() {
        let body = "// alpha beta gamma delta epsilon zeta eta theta";
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            "\n// ",
            cursor(0, body.chars().count()),
            &[body, "// "],
        );
        assert!(
            !edit.is_empty(),
            "the continuation made it a paste: {edit:?}"
        );
        assert_eq!(
            edit.lines,
            vec!["// alpha beta gamma delta", "// epsilon zeta eta theta"]
        );
        // After the marker the editor wrote on the new line.
        assert_eq!(caret(&edit), (2, 3));
        let after = applied(&edit, &[body, "// "]);
        assert_eq!(
            after,
            vec![
                "// alpha beta gamma delta",
                "// epsilon zeta eta theta",
                "// ",
            ]
        );
    }

    /// Enter in the middle of an over-long line: the editor has already put
    /// the text after the cursor on a new line; the wrap adds lines above
    /// that line, and the cursor moves down with it.
    #[test]
    fn enter_in_the_middle_moves_the_cursor_down_with_the_text() {
        let lines = ["// alpha beta gamma delta epsilon", "zeta"];
        let edit = wrap("rust", "x.rs", 20, "\n", cursor(0, 33), &lines);
        assert!(!edit.is_empty());
        assert_eq!(edit.lines, vec!["// alpha beta gamma", "// delta epsilon"]);
        assert_eq!(caret(&edit), (2, 0), "{edit:?}");
        // Nothing before the cursor is not past the column.
        assert!(wrap("rust", "x.rs", 20, "\n", cursor(0, 3), &lines).is_empty());
    }

    /// A block comment's closing marker never gains the space that triggered
    /// the wrap: after `*/` a space is trailing whitespace on a finished
    /// comment, and the cursor belongs after the text, before the marker.
    #[test]
    fn the_space_is_dropped_after_a_closing_marker() {
        let lines = [
            "/**",
            " * alpha beta gamma delta",
            " * epsilon zeta theta kappa lambda  */ ",
        ];
        let edit = wrap("typescript", "x.ts", 30, " ", cursor(2, 43), &lines);
        assert!(!edit.is_empty());
        for line in &edit.lines {
            assert!(
                !line.ends_with("*/ ") && !line.ends_with("*/  "),
                "space left after the closing marker: {line:?} in {edit:?}"
            );
        }
        let (line, column) = caret(&edit);
        assert_eq!(line, 3);
        let text = &applied(&edit, &lines)[line];
        assert!(
            !text[column..].trim_end().starts_with("*/ "),
            "cursor is past the closing marker: {text:?} at {column}"
        );
    }

    /// A space typed *before* a closing marker on the same line: the cursor
    /// stays after the text, before the marker.
    #[test]
    fn a_space_before_a_closing_marker_leaves_the_cursor_before_it() {
        // The typed space makes two before the marker -- a hard break's shape,
        // which a block comment does not have: the marker follows one space.
        let typed = "/** alpha beta gamma delta epsilon  */";
        let edit = wrap(
            "typescript",
            "x.ts",
            30,
            " ",
            cursor(0, typed.len() - 4),
            &[typed],
        );
        assert_eq!(
            edit.lines,
            vec!["/** alpha beta gamma delta", " * epsilon */"]
        );
        let (line, column) = caret(&edit);
        assert_eq!(&edit.lines[line][..column], " * epsilon", "{edit:?}");
    }

    /// Typing in the middle of a line: the cursor stays with the word it was
    /// behind, on whichever line the fill put it.
    #[test]
    fn a_space_inside_the_text_keeps_the_cursor_with_its_word() {
        let line = "// alpha beta gamma delta  epsilon";
        // A space after "delta ": the cursor is behind "delta", before the
        // second space and "epsilon".
        let edit = wrap(
            "rust",
            "x.rs",
            20,
            " ",
            cursor(0, "// alpha beta gamma delta ".chars().count()),
            &[line],
        );
        assert!(!edit.is_empty());
        let (at_line, column) = caret(&edit);
        assert_eq!(&edit.lines[at_line][..column], "// delta", "{edit:?}");
    }

    /// The cursor is reported in UTF-16 units, on the line the character it
    /// follows was put on -- with an astral character just before it.
    #[test]
    fn the_cursor_is_a_utf16_column_of_its_line() {
        let line = "// alpha beta gamma delta epsilon zeta 𝕏 ";
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(0, line.chars().map(char::len_utf16).sum()),
            &[line],
        );
        let (at_line, column) = caret(&edit);
        let last = &edit.lines[at_line];
        assert!(
            last.contains('𝕏'),
            "the test needs 𝕏 on the cursor's line: {last:?}"
        );
        assert_eq!(column, last.chars().map(char::len_utf16).sum());
    }

    /// Typing on, then on again: the second wrap starts from the first one's
    /// result and leaves every line within the column or holding one word.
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
        let document = applied(&first, &[body]);
        // The cursor sits at the end of the wrapped text; type the next word.
        let (line, column) = caret(&first);
        let at_line = document[line].clone();
        let typed = format!("{at_line} kappa ");
        let mut lines = document.clone();
        lines[line] = typed.clone();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let second = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(line, column + " kappa ".chars().count()),
            &refs,
        );
        let final_document = if second.is_empty() {
            lines.clone()
        } else {
            applied(&second, &refs)
        };
        for line in &final_document {
            let width: usize = line.chars().map(char::len_utf16).sum();
            assert!(
                width <= 30 || line.split_whitespace().count() <= 1,
                "a line stayed over the column: {line:?} in {final_document:?}"
            );
        }
        let joined: Vec<&str> = final_document
            .iter()
            .map(|l| l.trim_start_matches("//").trim())
            .flat_map(|t| t.split_whitespace())
            .collect();
        assert_eq!(
            joined,
            vec![
                "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota",
                "kappa"
            ],
            "a word was lost or welded"
        );
    }
}

mod prose {
    use super::*;

    /// The space that triggered the wrap survives it, so the next keystroke
    /// does not weld onto the last word -- and no doubled space appears.
    #[test]
    fn the_space_is_kept_at_the_end() {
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
        let last = edit.lines.last().unwrap();
        assert!(last.ends_with(' '), "the space was dropped: {edit:?}");
        assert!(
            !edit.lines.iter().any(|line| line.ends_with("  ")),
            "a doubled space appeared: {edit:?}"
        );
    }

    /// A word longer than the column is left to overflow rather than split:
    /// the keystroke that revealed it is not turned into an edit that only
    /// eats the typed space.
    #[test]
    fn an_unbreakable_line_is_left_as_typed() {
        let line = "// supercalifragilisticexpialidocious ";
        let edit = wrap("rust", "x.rs", 30, " ", cursor(0, line.len() - 1), &[line]);
        assert!(
            edit.is_empty(),
            "a single-line edit is never issued: {edit:?}"
        );
    }

    /// A Markdown list item's continuation lines up under the item's text,
    /// the way the wrap command puts them.
    #[test]
    fn a_list_items_continuation_lines_up_under_its_text() {
        let line = "- alpha beta gamma delta epsilon zeta ";
        let edit = wrap(
            "markdown",
            "x.md",
            30,
            " ",
            cursor(0, line.len() - 1),
            &[line],
        );
        assert_eq!(
            edit.lines,
            vec!["- alpha beta gamma delta", "  epsilon zeta "]
        );
    }

    /// A blockquote keeps its marker on the continuation line.
    #[test]
    fn a_blockquote_keeps_its_marker() {
        let line = "> alpha beta gamma delta epsilon zeta ";
        let edit = wrap(
            "markdown",
            "x.md",
            30,
            " ",
            cursor(0, line.len() - 1),
            &[line],
        );
        assert_eq!(
            edit.lines,
            vec!["> alpha beta gamma delta", "> epsilon zeta "]
        );
    }

    /// A hard break (two trailing spaces) is content: the line keeps it, and
    /// the cursor lands after it.
    #[test]
    fn a_hard_break_is_kept() {
        let line = "alpha beta gamma delta epsilon zeta  ";
        let edit = wrap(
            "markdown",
            "x.md",
            30,
            " ",
            cursor(0, line.len() - 1),
            &[line],
        );
        assert_eq!(edit.lines, vec!["alpha beta gamma delta epsilon", "zeta  "]);
        assert_eq!(caret(&edit), (1, "zeta  ".len()));
    }

    /// A docstring's body line wraps under the string's own indent, with the
    /// opening and closing lines untouched.
    #[test]
    fn a_docstring_body_line_wraps_under_its_indent() {
        let lines = [
            "def f():",
            "    \"\"\"",
            "    Alpha beta gamma delta epsilon zeta ",
            "    \"\"\"",
        ];
        let edit = wrap(
            "python",
            "x.py",
            30,
            " ",
            cursor(2, lines[2].len() - 1),
            &lines,
        );
        assert!(!edit.is_empty(), "typing in a docstring did nothing");
        assert_eq!((edit.start_line, edit.end_line), (2, 2));
        assert_eq!(
            edit.lines,
            vec!["    Alpha beta gamma delta", "    epsilon zeta "]
        );
        let after = applied(&edit, &lines);
        assert_eq!(after[1], "    \"\"\"");
        assert_eq!(after.last().map(String::as_str), Some("    \"\"\""));
        assert_eq!(caret(&edit), (3, "    epsilon zeta ".len()));
    }

    /// A docstring whose text starts on the opening line.
    #[test]
    fn a_docstring_opening_line_wraps() {
        let lines = ["\"\"\"Alpha beta gamma delta epsilon zeta ", "\"\"\""];
        let edit = wrap(
            "python",
            "x.py",
            30,
            " ",
            cursor(0, lines[0].len() - 1),
            &lines,
        );
        assert!(!edit.is_empty(), "the opening line did nothing: {edit:?}");
        assert_eq!(
            edit.lines,
            vec!["\"\"\"Alpha beta gamma delta", "epsilon zeta "]
        );
        assert_eq!(
            applied(&edit, &lines).last().map(String::as_str),
            Some("\"\"\"")
        );
    }

    /// A one-line docstring: the closing quotes follow the wrapped text.
    #[test]
    fn a_one_line_docstring_keeps_its_quotes() {
        let line = "\"\"\"café alpha beta gamma delta epsilon zeta \"\"\"";
        let edit = wrap(
            "python",
            "x.py",
            30,
            " ",
            cursor(0, line.len() - 3),
            &[line],
        );
        assert!(!edit.is_empty(), "{edit:?}");
        assert!(edit.lines.last().unwrap().ends_with("\"\"\""), "{edit:?}");
        assert_eq!(
            edit.lines
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n")
                .matches("\"\"\"")
                .count(),
            2
        );
    }

    /// A block comment's body line keeps its star and its closing line.
    #[test]
    fn a_block_comment_body_line_keeps_its_star() {
        let lines = ["/**", " * alpha beta gamma delta epsilon zeta ", " */"];
        let edit = wrap(
            "typescript",
            "x.ts",
            30,
            " ",
            cursor(1, lines[1].len() - 1),
            &lines,
        );
        assert_eq!((edit.start_line, edit.end_line), (1, 1));
        assert_eq!(
            edit.lines,
            vec![" * alpha beta gamma delta", " * epsilon zeta "]
        );
        let after = applied(&edit, &lines);
        assert_eq!(after[0], "/**");
        assert_eq!(after.last().map(String::as_str), Some(" */"));
    }

    /// An indented comment inside code keeps its indentation and leaves the
    /// code alone.
    #[test]
    fn an_indented_comment_keeps_its_indent() {
        let lines = ["fn main() {", "    // alpha beta gamma delta epsilon ", "}"];
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(1, lines[1].len() - 1),
            &lines,
        );
        assert_eq!(
            edit.lines,
            vec!["    // alpha beta gamma delta", "    // epsilon "]
        );
        assert_eq!(applied(&edit, &lines)[0], "fn main() {");
        assert_eq!(applied(&edit, &lines).last().map(String::as_str), Some("}"));
    }

    /// Non-ASCII text before the cursor: the engine must not panic, and the
    /// wrap must happen.
    #[test]
    fn non_ascii_text_before_the_cursor_survives() {
        let line = "// café naïve – alpha beta gamma delta epsilon zeta ";
        let edit = wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(0, line.chars().count()),
            &[line],
        );
        assert!(!edit.is_empty());
        assert!(edit.lines.iter().all(|l| l.starts_with("//")), "{edit:?}");
    }
}
