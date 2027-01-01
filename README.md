# Rewraps

Hard word wrapping for comments and prose, at the column you choose.

Put the cursor in a comment — or select text — and run **Rewraps: Wrap Selection
or Comment** from the command palette. The text is re-flowed to your column and
the comment markers are put back.

It also wraps Markdown files, plain text, and the inside of block comments,
docstrings included. As you type past the column, it wraps the line for you.

## Credit where it is due

Rewraps is an independent, from-scratch implementation **inspired by
[Rewrap](https://github.com/stkb/Rewrap) by Steve Baker**, which has done this
job well for VS Code and Visual Studio for years and whose documentation is the
best description of the problem that exists.

**No code or files from Rewrap are included here.** None of its source, its test
specifications or its data tables were copied; everything in this repository was
written for it. The overlap you can see — the same comment markers, the same
ideas about what must not be re-flowed — is the overlap of two implementations
of the same problem, not shared text. Where this behaves differently from
Rewrap, that is a deliberate choice, not an accident; see [Not the same as
Rewrap](#not-the-same-as-rewrap).

## Using it

| Command | What it does |
|---|---|
| **Rewraps: Wrap Selection or Comment** | Wraps the selection, or the comment/paragraph at the cursor |
| **Rewraps: Wrap at Column...** | Asks for a column first, then wraps |
| **Rewraps: Toggle Auto-Wrap for This File** | Turns auto-wrap on or off for the open file |

There is **no default key binding** — nothing is taken from you. To add one,
open *Keyboard Shortcuts*, search for `rewraps.wrap`, and bind it. In
`keybindings.json`:

```json
{ "key": "alt+q", "command": "rewraps.wrap",
  "when": "editorTextFocus && !editorReadonly" }
```

### Where the column comes from

The column is resolved the way Rewrap resolves it: **`rewraps.wrappingColumn`**
first, then the first **`editor.rulers`** entry — which also draws the guide you
aim at — then `editor.wordWrapColumn`, then 80. A language-specific list
replaces the global one, so this is the whole configuration:

```json
{
  "rewraps.wrappingColumn": 88,
  "[python]": { "rewraps.wrappingColumn": 72 },
  "[rust]":   { "rewraps.wrappingColumn": 0 }
}
```

**A column of 0 unwraps**: paragraphs are joined and the hard wraps are taken
out. The "Rewraps: Wrap at Column..." command does the same for one operation —
leave the box blank and press Enter to unwrap, Escape to do nothing.

When you type a space or press Enter past the column in a comment, that line is
wrapped and **the cursor goes with the text** -- after the space, or on the new
line below the words that moved down. See [Auto-wrap](#auto-wrap) for exactly
what it does and does not touch.

### Auto-wrap

Auto-wrap defaults to **on**. It fires when you type a space or press Enter at
a point past the column -- in a comment, a docstring, or prose -- and nothing
else: not on paste, undo or redo, a multi-cursor edit, or an auto-closing pair.
It is meant to stay out of your way, so it follows one rule above all: **only
the line you are typing on changes.**

- A break you put in on purpose, on a line above, stays exactly where you put
  it. Typing never re-flows lines you are not looking at.
- The lines below only move down. Code after a comment is never touched.
- The wrap is the one the **Wrap Selection or Comment** command would give that
  line: a block comment's stars, a hanging indent (`#    text`), a Markdown list
  item's or blockquote's marker all continue on the new line, so typing and the
  command agree.
- Text that the command leaves alone is left alone while typing too: code, a
  trailing comment after code, a fenced block, a table, a heading, an indented
  code sample in a doc comment.
- The space that triggered the wrap is kept, so the next word you type is
  separated from the last one; it is dropped only after a closing `*/`, where it
  would be trailing whitespace.
- Enter wraps the line it left behind even when the editor starts the next line
  with `// ` for you, and the cursor lands after that marker.
- A line that cannot be broken (one word longer than the column) is left as
  typed. The wrap joins the keystroke's undo step, so one undo takes back both
  the space and the wrap.

The status bar shows whether auto-wrap is on for the open file; the toggle
command overrides the setting per file. It is cheap: a keystroke that wraps
nothing costs a check of that one line, not a pass over the file.

## Not the same as Rewrap

Where this behaves differently from Rewrap, that is a deliberate choice:

- **No ruler cycling.** Rewrap moves to the next ruler when you wrap twice in a
  row. Here the first ruler is the column, always: the same command should do
  the same thing every time.
- **Fewer settings.** No double-sentence spacing, no "reformat" mode, no
  format-on-save, no custom-language JSON.
- **Nested block comments are counted**, so `(* a (* b *) c *)` and
  `/* a /* b */ c */` end where the language says they do.

## Supported languages

63 languages, each with fixtures: Ada, Batch, C, C#, C++, CMake, CSS, Clojure, Common Lisp, D, Dart, Dockerfile, Elixir, Elm, F#, Go, GraphQL, Groovy, HTML, Haskell, INI, JSON, Java, Julia, Kotlin, LaTeX, Lean, Less, Lua, MATLAB, Makefile, Markdown, OCaml, Objective-C, Octave, PHP, Perl, PlainText, PowerShell, Prolog, Protobuf, PureScript, Python, R, Ruby, Rust, reStructuredText, SCSS, SQL, Scala, Scheme, Sexp, Shell, Svelte, Swift, Tcl, TOML, TypeScript, Verilog, Vue, XAML, XML, YAML.

`cargo xtask coverage` prints the table with its fixture count, and the data
lives in [`languages/`](languages) — one JSON file per language.

A file whose language is not in the table is treated as plain text: its
paragraphs are wrapped and nothing else is touched. An unknown language never
damages a file; it just does less.

### Adding a language

Adding one is data, not code — that is a hard rule of the design, enforced by a
test that fails if a language name appears in the engine at all.

```json
{
  "$schema": "./schema.json",
  "name": "Scala",
  "ext": [".scala", ".sc"],
  "comments": [
    { "line": "///", "dialect": "markdown" },
    { "line": "//", "dialect": "markdown" },
    { "kind": "delimited", "start": "/*", "end": "*/", "nesting": true, "decorate": "*" }
  ]
}
```

1. `cargo xtask new-language scala --ext .scala --line // --block /* */`
2. Write a few cases in `tests/fixtures/scala.case`.
3. `cargo xtask bless scala` fills in the expected output — but only after the
   invariant checks pass, so it can never record damage as correct.

The build validates the file: two languages claiming one extension, a dialect
that does not exist, a string comment with no single-line policy, or a marker
that another shadows all fail the build rather than producing an editor that
looks like it works.

## The command line

The same engine, for scripts, editor plugins and pre-commit hooks:

```sh
rewraps --column 88 --lang rust < src/main.rs
rewraps --column 80 -i docs/*.md          # in place
rewraps --column 80 --check src/*.rs      # change nothing; exit 1 if it would
rewraps --list-languages
```

## Development

```sh
make check   # fmt, clippy, cargo test, a fuzz pass, wasm build, npm test
make fuzz    # a longer seeded fuzz campaign; SEED=<n> reproduces a failure
```

### Checking the engine against generated input

`scripts/fuzz.py` drives the release CLI over seeded generated input —
paragraphs, Markdown, comment files, block comments, docstrings, CJK, tabs and
a set of adversarial shapes — and checks the properties that are never a matter
of taste: it does not crash, nothing is written to stderr, the token sequence
survives, wrapping reaches a fixed point without cycling, and no line is over
the column unless it holds one unbreakable run. A failure names its seed;
`--seed <n>` re-runs that campaign exactly. The in-process side of the same
properties lives in `crates/rewrap-core/tests/properties.rs`, so `cargo test`
covers it too.

`scripts/invariants.py` sweeps Rewrap's published spec samples through the CLI
with the same properties. `scripts/oracle.py` additionally scores the line
breaks against that corpus.

The corpus is Rewrap's published specification, cloned at run time into a
temporary directory — none of it is stored here:

```sh
git clone --depth 1 -b prerelease https://github.com/stkb/Rewrap /tmp/rewrap-specs
cargo build --release -p rewrap-cli
python3 scripts/invariants.py
```

Nothing generated is committed: the wasm module and the bundled extension are
produced by the build, here and in CI.

The layout:

| Path | What it is |
|---|---|
| `crates/rewrap-core` | The engine. No dependencies, no I/O, no editor |
| `crates/rewrap-wasm` | The engine as a wasm module |
| `crates/rewrap-cli` | The `rewraps` command |
| `crates/xtask` | `new-language`, `bless`, `coverage` |
| `languages/` | One JSON file per language, plus the schema |
| `tests/fixtures/` | Behavioural cases, checked in both directions |
| `src/` | The VS Code extension |

## Licence

AGPL-3.0-only. See [LICENSE](LICENSE).
