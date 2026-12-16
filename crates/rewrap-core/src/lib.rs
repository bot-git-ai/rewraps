//! Hard word wrapping for comments and other text, at a given column.
//!
//! The whole engine is one function over strings: text in, an [`Edit`] out. It
//! holds no state, reads no files and knows no editor, which is what lets the
//! same code serve the extension (as wasm), the CLI and the tests.
//!
//! Wrapping is done by *structure*, not by syntax. A line is either something
//! that must be reproduced exactly -- code, a fenced block, a table, a doctest
//! -- or it is prose with a prefix. Prose is joined, re-flowed and re-prefixed;
//! everything else is copied through untouched. When the classifier does not
//! recognise a construct, it is copied through, so an unknown construct
//! degrades to "left alone" rather than to "mangled".

mod comment;
mod dialects;
mod edit;
mod language;
mod markdown;
mod typing;
mod width;
mod wrap;

pub use edit::{Edit, File, Position, Selection, Settings};
use language::string_opener;
pub use language::{Comment, Dialect, Kind, Language, LANGUAGES};
pub use typing::{auto_wrap_candidate, maybe_auto_wrap, maybe_auto_wrap_window};

/// One line of a block: what is emitted before the text, and the text.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub prefix: String,
    pub text: String,
}

impl Line {
    fn new(prefix: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            text: text.into(),
        }
    }

    fn full(&self) -> String {
        format!("{}{}", self.prefix, self.text)
    }

    fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.prefix.trim().is_empty()
    }
}

/// A run of output. Either reproduced as it was, or reflowed.
#[derive(Debug)]
pub(crate) enum Chunk {
    Verbatim(Vec<String>),
    Para(Para),
    /// Text appended to the end of the previous output line: a closing marker
    /// that shared its line with the last line of prose.
    Suffix(String),
}

impl Chunk {
    /// How many source lines the chunk stands for.
    fn line_count(&self) -> usize {
        match self {
            Chunk::Verbatim(lines) => lines.len(),
            Chunk::Para(para) => para.parts.len(),
            Chunk::Suffix(_) => 0,
        }
    }
}

/// A paragraph: the text of one or more source lines, plus how to prefix new
/// lines. `first` is used for the first output line, `cont` for the rest.
#[derive(Debug)]
pub(crate) struct Para {
    pub first: String,
    pub cont: String,
    pub parts: Vec<Part>,
}

#[derive(Debug)]
pub(crate) struct Part {
    pub text: String,
    /// The source line ended with two spaces, which Markdown reads as "keep
    /// this line break". The break is preserved and so are the spaces.
    pub hard_break: bool,
}

impl Para {
    fn new(first: impl Into<String>, cont: impl Into<String>) -> Self {
        Self {
            first: first.into(),
            cont: cont.into(),
            parts: Vec::new(),
        }
    }

    fn push(&mut self, text: &str) {
        // A hard break is two or more spaces at the *end of the source line*,
        // so it has to be read before any trimming. Every caller passes the
        // raw line text and trims here, which is what keeps the second and
        // later breaks of a paragraph alive: a trim at the call site erases
        // the marker before this check could see it. The break is
        // canonicalised to exactly two spaces on output, whatever was written.
        let hard_break = text.trim_end().len() + 2 <= text.len();
        self.parts.push(Part {
            text: text.trim().to_string(),
            hard_break,
        });
    }

    /// Reflow into output lines.
    fn render(&self, settings: &Settings, column: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut segment: Vec<&str> = Vec::new();
        let mut first = self.first.clone();
        for part in &self.parts {
            if part.hard_break {
                segment.push(&part.text);
                let text = segment.join(" ");
                let mut lines = wrap::fill(settings, &text, &first, &self.cont, column);
                if let Some(last) = lines.last_mut() {
                    last.push_str("  ");
                }
                out.append(&mut lines);
                segment.clear();
                first = self.cont.clone();
            } else {
                segment.push(&part.text);
            }
        }
        if !segment.is_empty() || out.is_empty() {
            let text = segment.join(" ");
            out.extend(wrap::fill(settings, &text, &first, &self.cont, column));
        }
        out
    }
}

impl Settings {
    /// The column actually used: 0 or less means "never wrap".
    fn effective_column(&self) -> usize {
        usize::try_from(self.column).unwrap_or(0)
    }
}

/// The length of `text` in UTF-16 code units -- the columns an editor counts.
///
/// Positions cross the engine's boundary in UTF-16 units, because that is what
/// every editor reports; inside, positions are counted in characters and
/// offsets in bytes, which is what string slicing needs. The two helpers below
/// are the only place the units meet.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The character index of the UTF-16 column `units` into `text`, clamped.
///
/// A column that lands in the middle of a surrogate pair (or past the end)
/// rounds down to the character that carries it, which is where an editor
/// rendering that column would put the cursor too.
pub(crate) fn chars_at_utf16(text: &str, units: usize) -> usize {
    let mut seen = 0usize;
    for (index, c) in text.chars().enumerate() {
        if seen + c.len_utf16() > units {
            return index;
        }
        seen += c.len_utf16();
    }
    text.chars().count()
}

/// Turn chunks into output lines.
fn render_chunks(chunks: &[Chunk], settings: &Settings, column: usize) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in chunks {
        match chunk {
            Chunk::Verbatim(lines) => out.extend(lines.iter().cloned()),
            Chunk::Para(para) => out.extend(para.render(settings, column)),
            Chunk::Suffix(suffix) => {
                if let Some(last) = out.last_mut() {
                    last.push_str(suffix);
                }
            }
        }
    }
    out
}

/// The language for this file, or a plain-text fallback.
///
/// A fallback rather than an error: an unknown language is a file the user
/// opened, and refusing to touch it is worse than wrapping its paragraphs. The
/// fallback never claims a marker, so a code file of an unknown language is
/// reproduced unchanged rather than having its code reflowed.
pub(crate) fn resolve(file: &File) -> Option<&'static Language> {
    Language::for_file(&file.language, &file.path)
}

/// The line ranges to wrap, in Rewrap's terms.
///
/// * No selections means the whole document -- what a formatter wants.
/// * An empty selection (a cursor) selects the whole paragraph it is in: it
///   becomes the *empty* range `(line, line-1)`, which claims any block that
///   overlaps it but stays empty itself.
/// * A selection ending at column 0 does not include that line, which is how
///   an editor reports "selected to the end of the previous line".
/// * Where ranges overlap, the emptier wins on the shared line: an empty
///   selection in a paragraph wraps the whole paragraph even if a second
///   selection only covered part of it.
fn selection_ranges(selections: &[Selection], count: usize) -> Vec<(usize, usize)> {
    if selections.is_empty() {
        return vec![(0, usize::MAX)];
    }
    let mut raw: Vec<(usize, usize)> = selections
        .iter()
        .map(|s| {
            let (top, bottom) = (
                s.anchor.line.min(s.active.line),
                s.anchor.line.max(s.active.line),
            );
            let empty = top == bottom && s.anchor.character == s.active.character;
            if empty {
                (top, top.saturating_sub(1))
            } else if s.active.line > s.anchor.line && s.active.character == 0 {
                (s.anchor.line, s.active.line.saturating_sub(1))
            } else if s.anchor.line > s.active.line && s.anchor.character == 0 {
                (s.active.line, s.anchor.line.saturating_sub(1))
            } else {
                (top, bottom)
            }
        })
        .collect();
    raw.sort_by_key(|&(start, end)| (start, end));
    // Merge/normalize in order. Two empties on the same line keep the last;
    // an empty beats a non-empty that touches its line.
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (start, end) in raw {
        match out.last_mut() {
            Some((last_start, last_end)) if start <= *last_end + 1 => {
                if start >= *last_start && *last_end < start {
                    // Empty range at the top of a non-empty one: empty wins,
                    // the non-empty starts below it.
                    if *last_start == *last_end + 1 && end >= *last_start {
                        *last_start = start;
                        *last_end = (*last_end).max(end);
                        continue;
                    }
                }
                if end < *last_start {
                    // Empty range at the bottom of a non-empty one.
                    if start == end + 1 && *last_start <= start {
                        *last_end = end;
                        continue;
                    }
                }
                *last_start = (*last_start).min(start);
                *last_end = (*last_end).max(end);
            }
            _ => out.push((start, end)),
        }
    }
    let _ = count;
    out
}

/// Wrap `lines` as the file's language, honouring `selections`.
///
/// Each selection is honoured on its own, in Rewrap's way: a cursor wraps the
/// block it is in (whole comment, or with `whole_comment` off only the
/// paragraph under the cursor); a selection wraps exactly the selected lines;
/// code is never wrapped even when it is all a selection covers. The edits
/// are computed per selection over the original text and merged, so one
/// selection's output can never be re-read as another's input.
#[must_use]
pub fn rewrap(file: &File, settings: &Settings, selections: &[Selection], lines: &[&str]) -> Edit {
    let column = settings.effective_column();
    let ranges = selection_ranges(selections, lines.len());
    let mut pieces: Vec<(usize, usize, Vec<String>)> = Vec::new();
    for &(start, end) in &ranges {
        let piece = if end == usize::MAX {
            // No selections: the whole document.
            wrap_region(file, settings, lines, 0, lines.len(), column)
        } else if start > end {
            // A cursor: wrap the block it is in.
            let (block_start, block_end) = cursor_block(file, settings, lines, start);
            wrap_region(file, settings, lines, block_start, block_end, column)
        } else {
            wrap_selected_lines(file, settings, lines, start, end, column)
        };
        if let Some((piece_start, piece_end, out)) = piece {
            if out != lines[piece_start..piece_end.min(lines.len())] {
                pieces.push((piece_start, piece_end, out));
            }
        }
    }
    edit_from_pieces(pieces, lines, selections)
}

/// Wrap a half-open line range as one region, or `None` when the range is empty.
fn wrap_region(
    file: &File,
    settings: &Settings,
    lines: &[&str],
    start: usize,
    end: usize,
    column: usize,
) -> Option<(usize, usize, Vec<String>)> {
    if start >= end || start >= lines.len() {
        return None;
    }
    let region_lines = &lines[start..end.min(lines.len())];
    let chunks = match resolve(file) {
        Some(language) => process_language(language, settings, region_lines),
        None => markdown::parse(settings, &plain(region_lines)),
    };
    let out = render_chunks(&chunks, settings, column);
    Some((start, end, out))
}

/// Wrap exactly the selected lines, as Rewrap does.
///
/// A selection is never widened. Lines that begin a comment are parsed as the
/// comment they begin, bounded by the selection; lines inside a block comment
/// or a docstring are wrapped as the *body* lines they are, with the
/// container's own markers re-emitted around them: the lines above and below
/// the selection are copied, the selected bodies are joined and re-flowed
/// under the prefix the container is written with. A code line is left alone.
fn wrap_selected_lines(
    file: &File,
    settings: &Settings,
    lines: &[&str],
    start: usize,
    end: usize,
    column: usize,
) -> Option<(usize, usize, Vec<String>)> {
    let Some(language) = resolve(file) else {
        return wrap_region(file, settings, lines, start, end.saturating_add(1), column);
    };
    if language.is_document() {
        return wrap_region(file, settings, lines, start, end.saturating_add(1), column);
    }
    let first_line = lines[start];
    if comment::opener(language, first_line).is_some() {
        // The selection opens the comment -- including a docstring's quotes:
        // the selected lines *are* the comment, bounded by the selection. A
        // line comment run is complete under its own markers; a delimited
        // comment runs to the end of the selection, and the lines after it
        // are copied.
        return wrap_region(file, settings, lines, start, end.saturating_add(1), column);
    }
    // Inside a container (a block comment, a docstring)? Rewrap splits the
    // container at the selection and wraps only the selected slice of its
    // body. The observable result equals wrapping the whole container and
    // trimming the edit to the lines that actually changed -- the same trim
    // Rewrap applies to every edit -- because the container's own markers and
    // any untouched paragraph reproduce themselves byte for byte.
    if let Some((container_first, container_last)) = comment_block(language, lines, start) {
        if end <= container_last {
            let (piece_first, piece_end, out) = wrap_region(
                file,
                settings,
                lines,
                container_first,
                container_last + 1,
                column,
            )?;
            // Trim unchanged lines from both ends, then clip to the selection.
            let mut head = piece_first;
            let mut tail = piece_end;
            while head < tail && head < start && out[head - piece_first] == lines[head] {
                head += 1;
            }
            while tail > head && tail - 1 > end && out[tail - 1 - piece_first] == lines[tail - 1] {
                tail -= 1;
            }
            if head == tail {
                return None;
            }
            // The tail trim drops input lines the render reproduced exactly;
            // the replacement keeps everything else the render made, grown or
            // not.
            let kept = out.len() - (piece_end - tail);
            return Some((head, tail, out[head - piece_first..kept].to_vec()));
        }
        // The selection spills out of the comment; wrap the selection as a
        // region rather than inventing a boundary.
        return wrap_region(file, settings, lines, start, end.saturating_add(1), column);
    }
    // The selection starts on a line of code but may hold a comment below it
    // (a cursor's expansion in a docstring includes the code line above, for
    // instance). Wrap the whole selection as a region: the parser copies code
    // lines verbatim and wraps the comment.
    for line in &lines[start..=end.min(lines.len().saturating_sub(1))] {
        if comment::opener(language, line).is_some() {
            return wrap_region(file, settings, lines, start, end.saturating_add(1), column);
        }
    }
    // Nothing wrap-able in the selection: a line of code gets nothing.
    None
}

/// The block a cursor wraps.
///
/// In a comment, the whole comment (or, with `whole_comment` off, only the
/// paragraph of it the cursor is in). In a document, the paragraph. Code
/// gets nothing: wrapping code is not a thing this tool does.
fn cursor_block(file: &File, settings: &Settings, lines: &[&str], at: usize) -> (usize, usize) {
    let line = lines[at];
    if line.trim().is_empty() {
        return (at, at + 1);
    }
    if let Some(language) = resolve(file) {
        if !language.is_document() {
            if let Some((first, last)) = comment_block(language, lines, at) {
                if settings.whole_comment {
                    return (first, last + 1);
                }
                // Only the paragraph, inside the comment's own body. The
                // comment is re-parsed so the markers keep their shape; the
                // paragraph is found on marker-stripped lines.
                let stripped: Vec<String> = (first..=last)
                    .map(|i| {
                        let line = lines[i];
                        let from = comment::content_offset(language, line);
                        line[from..].to_string()
                    })
                    .collect();
                let refs: Vec<&str> = stripped.iter().map(String::as_str).collect();
                let (ps, pe) = paragraph(&refs, at - first);
                return (first + ps, first + pe);
            }
            // Not inside a comment: nothing to do to a line of code.
            return (at, at + 1);
        }
    }
    paragraph(lines, at)
}

/// Merge per-selection replacements over untouched lines into one edit.
///
/// Pieces must not overlap -- [`selection_ranges`] guarantees it -- and each
/// is an in-place replacement of `start..end` by its own output. Lines no
/// piece touched are copied through, which is the property a formatter owes
/// the rest of the file.
fn edit_from_pieces(
    mut pieces: Vec<(usize, usize, Vec<String>)>,
    lines: &[&str],
    selections: &[Selection],
) -> Edit {
    if pieces.is_empty() {
        return Edit::empty();
    }
    pieces.sort_by_key(|&(start, _, _)| start);
    let mut out: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    let mut first = usize::MAX;
    let mut last = 0usize;
    for (start, end, replacement) in pieces.iter() {
        // Between pieces the original lines are inside the replaced range and
        // ride along. Before the first piece there is no replaced range: the
        // edit starts at the first piece.
        if !out.is_empty() || first != usize::MAX {
            out.extend(lines[cursor..*start].iter().map(|l| (*l).to_string()));
        }
        out.extend(replacement.iter().cloned());
        first = first.min(*start);
        last = last.max(*start + replacement.len());
        cursor = *end;
    }
    let _ = last;
    let mut edit = Edit::replace(first.min(lines.len().saturating_sub(1)), cursor.max(1), out);
    // Selections ride through the trim the caller applies, so they are mapped
    // the same way as before: clamped into the edited region.
    let len = edit.lines.len();
    let last_line = len.saturating_sub(1);
    edit.selections = Some(
        selections
            .iter()
            .map(|selection| {
                let map = |position: Position| Position {
                    line: edit.start_line
                        + (position.line.saturating_sub(edit.start_line)).min(last_line),
                    character: position.character,
                };
                Selection {
                    anchor: map(selection.anchor),
                    active: map(selection.active),
                }
            })
            .collect(),
    );
    edit
}

/// Lines that carry no prefix.
pub(crate) fn plain(lines: &[&str]) -> Vec<Line> {
    lines.iter().map(|line| Line::new("", *line)).collect()
}

/// Grow a single-line region to the block that line belongs to.
///
/// Three shapes, in the order they can be decided: a comment that begins its
/// line grows to its whole run (or to the block-comment markers around it); a
/// line of prose grows to its blank-line-delimited paragraph; anything else --
/// code -- stays exactly where it is, because wrapping code is not a thing this
/// tool does.
pub(crate) fn expand(file: &File, lines: &[&str], at: usize) -> (usize, usize) {
    let line = lines[at];
    if line.trim().is_empty() {
        return (at, at + 1);
    }
    if let Some(language) = resolve(file) {
        if !language.is_document() {
            if let Some((first, last)) = comment_block(language, lines, at) {
                return (first, last + 1);
            }
            // Not inside a comment: nothing to do to a line of code.
            return (at, at + 1);
        }
    }
    paragraph(lines, at)
}

/// The comment containing line `at`, if any.
///
/// A comment is a *block*, and the block is what gets wrapped. Wrapping the line
/// under the cursor instead loses everything the block encodes: a hanging indent
/// (`#    text`), the star column of a block comment, the alignment of a
/// run-on comment. So the run is found by shape, not by "is this line a comment
/// line":
///
/// * a run of the **same marker** -- `//`, `#`, `///` -- at the same indent is
///   one comment, whatever its indents below the marker;
/// * a block comment is the lines from its opening marker to its closing one,
///   found by counting, because they nest in Rust and OCaml.
fn comment_block(language: &'static Language, lines: &[&str], at: usize) -> Option<(usize, usize)> {
    let line = lines[at];
    let indent = crate::markdown::leading_whitespace(line);
    let rest = &line[indent.len()..];

    // A line that opens a comment: the run starts here.
    if let Some(comment) = opener_marker(language, rest) {
        return Some(match comment.kind {
            Kind::Line => line_run(lines, at, &indent, comment.start),
            _ => delimited_block(lines, at, comment),
        });
    }

    // A line that opens a docstring. Its opening quotes are also its closing
    // quotes, so the block cannot be found by looking for the closer on this
    // line: either the string closes further along the line (a one-liner, and
    // the line is the whole block), or it closes on a later line.
    if let Some(comment) = language
        .comments
        .iter()
        .find(|comment| comment.kind == Kind::String && string_opener(line, comment).is_some())
    {
        let open = string_opener(line, comment)?;
        if line[open + comment.start.len()..].contains(comment.end) {
            return Some((at, at));
        }
        let mut last = at + 1;
        while last < lines.len() && !lines[last].contains(comment.end) {
            last += 1;
        }
        // Unterminated: not a comment yet, and the parser leaves it alone.
        return (last < lines.len()).then_some((at, last));
    }

    // A continuation line: ` * text` inside a block comment, or the closing
    // line. Find the block that is still open here.
    if let Some(comment) = comment::open_at(language, lines, at) {
        return Some(delimited_block(lines, at, comment));
    }

    // A run-on comment: a line with no marker of its own, indented no further
    // than the marker, continues the run above it. That is the shape a comment
    // takes once a wrap has moved a word onto a line without a marker.
    let previous = lines.get(at.checked_sub(1)?)?;
    let previous_indent = crate::markdown::leading_whitespace(previous);
    let marker = opener_marker(language, &previous[previous_indent.len()..])?;
    if marker.kind == Kind::Line && indent.len() <= previous_indent.len() {
        return Some(line_run(lines, at, &previous_indent, marker.start));
    }
    None
}

fn opener_marker(language: &Language, rest: &str) -> Option<&'static Comment> {
    let mut best: Option<&'static Comment> = None;
    for comment in language.comments {
        if comment.kind == Kind::String || !rest.starts_with(comment.start) {
            continue;
        }
        if let Some(next) = comment.not_followed_by.chars().next() {
            if rest[comment.start.len()..].starts_with(next) {
                continue;
            }
        }
        if best.is_none_or(|current| comment.start.len() > current.start.len()) {
            best = Some(comment);
        }
    }
    best
}

/// Every line of a run of the same marker at the same indent, including run-on
/// lines that carry no marker but are indented to the marker's own level.
fn line_run(lines: &[&str], at: usize, indent: &str, marker: &str) -> (usize, usize) {
    let starts = |line: &str| {
        line.strip_prefix(indent)
            .is_some_and(|rest| rest.starts_with(marker))
    };
    // A line with no marker that is not indented past the marker's own level
    // continues the paragraph above it -- but only looked at *upward*. The
    // shape is what a wrap leaves behind: every line a wrap writes carries the
    // marker, so the only markerless line in a wrapped block is its last. A
    // markerless line *below* is just as likely to be the code that follows
    // the comment, which a downward run-on match used to swallow into the
    // paragraph and rewrite.
    let continues_up =
        |line: &str| starts(line) || (!line.trim().is_empty() && !line.starts_with(' '));

    let mut first = at;
    while first > 0 && continues_up(lines[first - 1]) {
        first -= 1;
    }
    let mut last = at;
    while last + 1 < lines.len() && starts(lines[last + 1]) {
        last += 1;
    }
    // Never swallow code above: a run may not start on a line that is not part
    // of it.
    while first < at && !starts(lines[first]) {
        first += 1;
    }
    (first, last)
}

/// Every line from a block comment's opening marker to its closing one.
fn delimited_block(lines: &[&str], at: usize, comment: &'static Comment) -> (usize, usize) {
    let mut first = at;
    let mut depth = 0usize;
    // Walk up until a line leaves the comment open before it.
    while first > 0 {
        let previous = lines[first - 1];
        let (opens, closes) = count_markers(previous, comment, comment.nesting);
        depth = depth.saturating_add(opens).saturating_sub(closes);
        first -= 1;
        if depth > 0 {
            break;
        }
    }
    let mut last = at;
    while last + 1 < lines.len() && !lines[last].contains(comment.end) {
        last += 1;
    }
    (first, last)
}

fn count_markers(text: &str, comment: &Comment, nesting: bool) -> (usize, usize) {
    let mut opens = 0usize;
    let mut closes = 0usize;
    let mut position = 0usize;
    while position < text.len() {
        let rest = &text[position..];
        if nesting && rest.starts_with(comment.start) {
            opens += 1;
            position += comment.start.len();
            continue;
        }
        if rest.starts_with(comment.end) {
            closes += 1;
            position += comment.end.len();
            continue;
        }
        position += rest.chars().next().map_or(1, char::len_utf8);
    }
    (opens, closes)
}

/// The blank-line-delimited paragraph containing `at`.
fn paragraph(lines: &[&str], at: usize) -> (usize, usize) {
    let mut first = at;
    let mut last = at;
    while first > 0 && !lines[first - 1].trim().is_empty() {
        first -= 1;
    }
    while last + 1 < lines.len() && !lines[last + 1].trim().is_empty() {
        last += 1;
    }
    (first, last + 1)
}

/// The processor for a language: whole-document prose, or code with comments.
pub(crate) fn process_language(
    language: &Language,
    settings: &Settings,
    lines: &[&str],
) -> Vec<Chunk> {
    if let Some(dialect) = language.document {
        return dialects::parse_document(dialect, settings, &plain(lines));
    }
    comment::parse(language, settings, lines)
}

/// The names of every language the engine knows, for the editor to offer and
/// for the CLI's `--list-languages`.
#[must_use]
pub fn languages() -> Vec<&'static str> {
    LANGUAGES.iter().map(|language| language.name).collect()
}

/// The editor ids the table answers to, which is what a fixture names.
#[must_use]
pub fn language_ids() -> Vec<&'static str> {
    LANGUAGES.iter().map(|language| language.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            column: 20,
            tab_width: 4,
            ..Default::default()
        }
    }

    fn markdown() -> File {
        File {
            language: "markdown".into(),
            path: "x.md".into(),
        }
    }

    fn run(input: &[&str]) -> Vec<String> {
        let edit = rewrap(&markdown(), &settings(), &[], input);
        if edit.is_empty() {
            input.iter().map(|line| (*line).to_string()).collect()
        } else {
            edit.lines
        }
    }

    #[test]
    fn a_blank_line_ends_a_paragraph() {
        assert_eq!(
            run(&["alpha beta gamma delta", "", "one two three four five"]),
            vec![
                "alpha beta gamma",
                "delta",
                "",
                "one two three four",
                "five"
            ]
        );
    }

    #[test]
    fn a_fenced_block_is_never_touched() {
        let input = ["```", "alpha beta gamma delta epsilon", "```"];
        assert_eq!(run(&input), input.to_vec());
    }

    #[test]
    fn wrapping_is_idempotent() {
        let once = run(&["alpha beta gamma delta epsilon zeta"]);
        let twice = run(&once.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(once, twice);
    }

    #[test]
    fn an_unchanged_document_produces_no_edit() {
        let edit = rewrap(&markdown(), &settings(), &[], &["short"]);
        assert!(edit.is_empty());
    }

    #[test]
    fn two_trailing_spaces_keep_their_line_break() {
        let out = run(&["alpha beta  ", "gamma delta epsilon zeta"]);
        assert!(out[0].ends_with("  "), "{out:?}");
    }
}
