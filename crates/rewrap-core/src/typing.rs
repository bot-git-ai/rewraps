//! Auto-wrap: what happens on the keystroke that pushes a line past the column.
//!
//! This is the feature that runs while someone types, so it is held to a
//! stricter standard than the wrap command. The command re-flows a whole
//! paragraph on request; typing must be *local and predictable*, or it fights
//! the person at the keyboard. The contract, pinned in `tests/typing.rs`:
//!
//! * **Only typing triggers it**: a single space typed at a caret, or Enter --
//!   optionally carrying the editor's own comment continuation (`\n// `). A
//!   paste, a deletion, an undo, a multi-cursor edit, an auto-closing pair:
//!   never.
//! * **Only the typed line changes.** Lines above the cursor are never
//!   re-flowed -- a break the user put in on purpose stays where they put it --
//!   and lines below only move down. The wrap is the one the wrap command
//!   would give that line, with the paragraph's own prefixes (stars, hanging
//!   indents, list markers, quotes), so typing and the command agree.
//! * **Frozen text stays frozen.** A line the parser will not re-flow -- code,
//!   a fence, a table, a tag-only line, an indented sample -- is never typed
//!   into, however long it gets.
//! * **The cursor stays with the text**: after the space that was kept, and
//!   after Enter on the new line, below the text that was pushed down.
//! * **The space that triggered the wrap survives it**, so the next keystroke
//!   does not weld onto the last word -- unless it would be trailing
//!   whitespace after a closing marker.
//! * **No edit is a no-op.** A line that cannot be broken (one unbreakable
//!   run) is left exactly as typed.

use crate::language::{Kind, Language};
use crate::wrap::fill;
use crate::{Chunk, Edit, File, Para, Position, Selection, Settings};

/// What the user typed, when the insertion is a keystroke at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keystroke {
    /// A single space (or tab) at a caret.
    Space,
    /// Enter. The editor may have inserted the next line's indentation and
    /// its comment continuation after the newline; `indent` is the width of
    /// that, in UTF-16 units, and the cursor belongs after it.
    Enter { indent: usize },
}

/// The end-of-line sequence `inserted` starts with, if any.
fn eol(inserted: &str) -> Option<&'static str> {
    if inserted.starts_with("\r\n") {
        Some("\r\n")
    } else if inserted.starts_with('\n') {
        Some("\n")
    } else {
        None
    }
}

/// The line-comment markers `language` writes after Enter, longest first.
fn continuation_markers(language: Option<&'static Language>) -> Vec<&'static str> {
    let Some(language) = language else {
        return Vec::new();
    };
    let mut markers: Vec<&'static str> = language
        .comments
        .iter()
        .filter(|comment| comment.kind == Kind::Line)
        .map(|comment| comment.start.trim_end())
        .collect();
    // The decoration a block comment's body lines carry (` * `) is continued
    // by editors the same way a line marker is.
    for comment in language.comments {
        if comment.kind == Kind::Delimited && !comment.decorate.is_empty() {
            markers.push(comment.decorate);
        }
    }
    markers.sort_by_key(|marker| std::cmp::Reverse(marker.len()));
    markers.dedup();
    markers
}

/// Classify an insertion as a keystroke.
///
/// `language` is the file's language, needed only to recognise an Enter that
/// carries a comment continuation: editors insert `\n// ` at the start of
/// the next line by default, and that must count as Enter, not as a paste.
fn keystroke(inserted: &str, language: Option<&'static Language>) -> Option<Keystroke> {
    if inserted.is_empty() {
        return None;
    }
    match eol(inserted) {
        Some(eol) => {
            let after = &inserted[eol.len()..];
            // After the newline: nothing, indentation, or indentation plus
            // the comment marker the editor continues the block with.
            let indent = after.len() - after.trim_start().len();
            if !after[..indent].chars().all(char::is_whitespace) {
                return None;
            }
            let rest = after[indent..].trim_end();
            if !rest.is_empty() && !continuation_markers(language).contains(&rest) {
                return None;
            }
            Some(Keystroke::Enter {
                indent: crate::utf16_len(after),
            })
        }
        // A single space (or tab) at a caret. Anything longer is a paste.
        None if inserted.chars().count() == 1 && inserted.chars().all(char::is_whitespace) => {
            Some(Keystroke::Space)
        }
        None => None,
    }
}

/// Whether typing `inserted` at `character` of `line` could wrap.
///
/// The cheap half of [`maybe_auto_wrap`], for a caller that runs on every
/// keystroke and would rather not copy the whole document to find out: the
/// insertion has to be a keystroke, and the text before the cursor has to be
/// past the column. `character` is a UTF-16 column, as editors report it.
#[must_use]
pub fn auto_wrap_candidate(
    file: &File,
    settings: &Settings,
    inserted: &str,
    character: usize,
    line: &str,
) -> bool {
    if settings.effective_column() == 0 {
        return false;
    }
    if keystroke(inserted, crate::resolve(file)).is_none() {
        return false;
    }
    let typed_end = typed_end(line, inserted, character);
    let head: String = line.chars().take(typed_end).collect();
    settings.width(0, &head) > settings.effective_column()
}

/// Where the cursor sits on the typed line, in characters, once the
/// insertion is in the document: past it for a space, at the insertion point
/// for a newline (the cursor is already on the next line, and `at` is where
/// the split happened).
fn typed_end(line: &str, inserted: &str, character: usize) -> usize {
    if eol(inserted).is_some() {
        crate::chars_at_utf16(line, character)
    } else {
        let end = character.saturating_add(crate::utf16_len(inserted));
        crate::chars_at_utf16(line, end).min(line.chars().count())
    }
}

/// Auto-wrap: the edit that should happen when `inserted` was typed at `at`.
///
/// Deliberately conservative. It fires only for whitespace inserted into a
/// line that is already past the column, which is the "I kept typing and the
/// line grew" case, and it re-flows exactly that line. Everything else --
/// a paste, a deletion, a multi-cursor edit, a line the parser freezes --
/// returns an empty edit, because an automatic edit that guesses wrong fights
/// the user's own undo history.
///
/// The document is the *post-insertion* one: the editor applies the keystroke
/// first and reports the change with the text already in place, at the
/// position the insertion started at.
#[must_use]
pub fn maybe_auto_wrap(
    file: &File,
    settings: &Settings,
    inserted: &str,
    at: Position,
    lines: &[&str],
) -> Edit {
    match maybe_auto_wrap_window(file, settings, inserted, at, lines, 0, lines.len()) {
        Some(edit) => edit,
        None => Edit::empty(),
    }
}

/// [`maybe_auto_wrap`] over a window of the document, for an editor that
/// would rather not copy the whole document on a keystroke.
///
/// `lines` is the document from line `from` onwards -- the whole of it when
/// `from` is 0 -- and `at.line` is relative to `lines`. The typed line's
/// block is looked for inside the window; `None` means it ran to the window's
/// edge without a boundary of its own, so the answer needs more lines and the
/// caller should call again with the whole document.
#[must_use]
pub fn maybe_auto_wrap_window(
    file: &File,
    settings: &Settings,
    inserted: &str,
    at: Position,
    lines: &[&str],
    from: usize,
    document_len: usize,
) -> Option<Edit> {
    let keystroke = keystroke(inserted, crate::resolve(file))?;
    if at.line >= lines.len() {
        return None;
    }
    let line = lines[at.line];
    if !auto_wrap_candidate(file, settings, inserted, at.character, line) {
        return None;
    }
    let typed_end = typed_end(line, inserted, at.character);

    let (chunks, offset) = block_around(file, settings, lines, at.line, from, document_len)?;
    let mut index = 0usize;
    let mut typed: Option<(&Para, usize)> = None;
    let mut suffix: Option<&String> = None;
    for (position, chunk) in chunks.iter().enumerate() {
        let count = chunk.line_count();
        if count == 0 {
            continue;
        }
        if offset < index + count {
            match chunk {
                // Not prose: the parser freezes it, and so does typing.
                Chunk::Verbatim(_) => return None,
                Chunk::Para(para) => {
                    typed = Some((para, offset - index));
                    // A closing marker that shared the typed line's text --
                    // `... zeta */` -- is re-emitted after the wrapped text.
                    if offset - index + 1 == count {
                        if let Some(Chunk::Suffix(text)) = chunks.get(position + 1) {
                            suffix = Some(text);
                        }
                    }
                }
                Chunk::Suffix(_) => {}
            }
            break;
        }
        index += count;
    }
    let (para, part_index) = typed?;
    let part = &para.parts[part_index];
    let first = if part_index == 0 {
        para.first.as_str()
    } else {
        para.cont.as_str()
    };
    let column = settings.effective_column();
    let mut out = fill(settings, &part.text, first, &para.cont, column);
    // One line means nothing was broken: the text is one unbreakable run, and
    // an edit that only trimmed the typed space would eat the keystroke.
    if out.len() < 2 {
        return None;
    }

    // The cursor's place in the text, in characters from the start of the
    // part. `part.text` is the line's body trimmed, so it is found in the
    // line; the fallback is the first non-blank character.
    let text_start = line
        .find(part.text.as_str())
        .unwrap_or_else(|| line.len() - line.trim_start().len());
    let text_start = line[..text_start].chars().count();
    let cursor = typed_end
        .saturating_sub(text_start)
        .min(part.text.chars().count());

    // Where the cursor was, relative to the typed line's own text: at its
    // end (the usual place to type), or inside it.
    let at_end = typed_end >= line.trim_end().chars().count();

    // What the last output line ends with, decided before anything is
    // appended to it, because the cursor's column is measured against it:
    // a space typed at the very end is kept so the next word is separated --
    // unless a closing marker follows, where it would be trailing whitespace
    // on a finished comment, or the line ends in a hard break, which the
    // typed space completes. A hard break is content, but only in prose: a
    // block comment's closing marker is not preceded by one.
    let (kept_space, hard_break) = match keystroke {
        Keystroke::Space if at_end && suffix.is_none() => (!part.hard_break, part.hard_break),
        Keystroke::Enter { .. } if suffix.is_none() => (false, part.hard_break),
        _ => (false, false),
    };
    if let Some(last) = out.last_mut() {
        if kept_space {
            last.push(' ');
        } else if hard_break {
            last.push_str("  ");
        }
    }
    // The cursor's column, measured before a closing marker is appended.
    let text_end = out.last().map_or(0, |last| crate::utf16_len(last));
    if let (Some(last), Some(suffix)) = (out.last_mut(), suffix) {
        last.push_str(suffix);
    }

    // Everything below names document lines: the edit is applied to the whole
    // document, and the caller only ever passed a window of it. The relative
    // line was needed to look the typed line up in `lines`; from here on the
    // answer must be in the document's own coordinates.
    let at = Position {
        line: from + at.line,
        ..at
    };

    let position = match keystroke {
        // The cursor is already on the new line; the wrap moved that line
        // down by the lines it added, and the cursor goes with it, after the
        // indentation the editor inserted.
        Keystroke::Enter { indent } => Position {
            line: at.line + out.len(),
            character: indent,
        },
        // At the end of the text: after it, past the space that was kept and
        // before any closing marker.
        Keystroke::Space if at_end => Position {
            line: at.line + out.len() - 1,
            character: text_end,
        },
        // Inside the text: after the last non-space character before the
        // cursor, on whichever line the fill put it.
        Keystroke::Space => {
            let wanted = part
                .text
                .chars()
                .take(cursor)
                .filter(|c| !c.is_whitespace())
                .count();
            let (offset, column) = locate(&out, first, &para.cont, wanted);
            Position {
                line: at.line + offset,
                character: column,
            }
        }
    };

    let mut edit = Edit::replace(at.line, at.line + 1, out);
    edit.selections = Some(vec![Selection {
        anchor: position,
        active: position,
    }]);
    Some(edit)
}

/// The block around line `at`, parsed into chunks, with the typed line's
/// offset into them.
///
/// `lines` is what the caller passed -- the whole document, or a window of it
/// starting at document line `from` -- and the block must lie inside it: if
/// it runs to an edge that is not the document's own, it may continue beyond
/// what was passed, and the answer is `None`: the caller needs more lines.
fn block_around(
    file: &File,
    settings: &Settings,
    lines: &[&str],
    at: usize,
    from: usize,
    document_len: usize,
) -> Option<(Vec<Chunk>, usize)> {
    let to = lines.len();
    let (block_start, block_end) = crate::expand(file, lines, at);
    // The block has a boundary of its own on both sides, or the side is the
    // document's. Otherwise it may continue past what was passed.
    let starts_here = block_start > 0 || from == 0;
    let ends_here = block_end < to || from + to == document_len;
    if !(starts_here && ends_here) {
        return None;
    }
    let region = &lines[block_start..block_end];
    Some((parse_block(file, settings, region), at - block_start))
}

/// The chunks a region parses into, by the file's language.
fn parse_block(file: &File, settings: &Settings, region: &[&str]) -> Vec<Chunk> {
    match crate::resolve(file) {
        Some(language) => crate::process_language(language, settings, region),
        None => crate::markdown::parse(settings, &crate::plain(region)),
    }
}

/// The position just after the `wanted`-th non-space character of the output.
///
/// Prefixes are skipped, not counted: a comment marker repeated on every line
/// is not text the cursor can be "inside". The column returned is in UTF-16
/// units -- what an editor puts in a Position.
fn locate(lines: &[String], first: &str, cont: &str, wanted: usize) -> (usize, usize) {
    let prefix_chars = |index: usize| {
        let prefix = if index == 0 { first } else { cont };
        prefix.chars().count()
    };
    if wanted == 0 {
        let start = lines
            .first()
            .map_or(0, |_| prefix_chars(0).min(lines[0].chars().count()));
        return (0, start);
    }
    let mut seen = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let skip = prefix_chars(index);
        let mut units = 0usize;
        for (at, character) in line.chars().enumerate() {
            if at >= skip && !character.is_whitespace() {
                seen += 1;
                if seen == wanted {
                    return (index, units + character.len_utf16());
                }
            }
            units += character.len_utf16();
        }
    }
    // Past the end: the last line, after its last character.
    let last = lines.len().saturating_sub(1);
    let column = lines.get(last).map_or(0, |line| crate::utf16_len(line));
    (last, column)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn language(name: &str) -> Option<&'static Language> {
        crate::Language::for_file(name, "x")
    }

    #[test]
    fn a_space_is_a_space_and_anything_longer_is_not_typing() {
        assert_eq!(keystroke(" ", None), Some(Keystroke::Space));
        assert_eq!(keystroke("\t", None), Some(Keystroke::Space));
        assert_eq!(keystroke("  ", None), None);
        assert_eq!(keystroke("x", None), None);
        assert_eq!(keystroke("", None), None);
    }

    #[test]
    fn enter_is_enter_even_with_the_editors_comment_continuation() {
        assert_eq!(keystroke("\n", None), Some(Keystroke::Enter { indent: 0 }));
        assert_eq!(
            keystroke("\n    ", None),
            Some(Keystroke::Enter { indent: 4 })
        );
        assert_eq!(
            keystroke("\r\n\t", None),
            Some(Keystroke::Enter { indent: 1 })
        );
        let rust = language("rust");
        assert_eq!(
            keystroke("\n// ", rust),
            Some(Keystroke::Enter { indent: 3 })
        );
        assert_eq!(
            keystroke("\n    /// ", rust),
            Some(Keystroke::Enter { indent: 8 })
        );
        let c = language("c");
        assert_eq!(keystroke("\n * ", c), Some(Keystroke::Enter { indent: 3 }));
        // Text after the marker is not a continuation the editor writes.
        assert_eq!(keystroke("\n// text", rust), None);
        assert_eq!(keystroke("\nfn ", rust), None);
        // A marker the language does not have is not a continuation either.
        assert_eq!(keystroke("\n// ", language("python")), None);
    }

    #[test]
    fn a_cursor_inside_the_text_stays_with_its_word() {
        let lines: Vec<String> = ["// alpha beta gamma", "// delta"]
            .iter()
            .map(|line| (*line).to_string())
            .collect();
        // "alpha" is five non-space characters, so the seventh is the "e" of
        // "beta": the cursor sits after it, on the line it is on.
        assert_eq!(
            locate(&lines, "// ", "// ", 7),
            (0, "// alpha be".chars().count())
        );
        // The ninth is the "a" of "beta": the cursor sits after the word.
        assert_eq!(
            locate(&lines, "// ", "// ", 9),
            (0, "// alpha beta".chars().count())
        );
        // Past the end: the last line, after its last character.
        assert_eq!(
            locate(&lines, "// ", "// ", 99),
            (1, "// delta".chars().count())
        );
        // Before any text: the start of the text on the first line.
        assert_eq!(locate(&lines, "// ", "// ", 0), (0, 3));
    }
}
