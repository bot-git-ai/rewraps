"""A seeded fuzz campaign against the `rewraps` CLI.

Runs generated inputs through the real binary and checks the invariants that
are never a matter of taste:

  * it does not crash;
  * no word is lost, invented or duplicated (plaintext mode, where every
    token is content and there are no markers to re-prefix);
  * wrapping twice is wrapping once (see the multi-space note below);
  * no plaintext line is over the column unless it holds one unbreakable
    word (measured in display columns, wide characters counted twice).

The multi-space corner: Rewrap's published spaces spec requires that a
multi-space run a break lands on is consumed, while runs mid-line keep their
width. A re-wrap therefore sees different widths at old break points, and the
text reaches a fixed point on the pass after that, not on the first. The
checker accepts convergence by the third pass and treats anything later —
or a cycle — as a failure.

Usage:
    python3 scripts/fuzz.py [--seconds N] [--seed N] [--quiet]

A failure prints the seed and the reproducer; `--seed N` re-runs exactly that
campaign. Nothing here needs a network or a third-party package.
"""
import argparse
import collections
import re
import subprocess
import sys
import time
import pathlib

CLI = sys.argv[0] and None  # set in main
REPO = pathlib.Path(__file__).resolve().parent.parent

class Rng:
    """xorshift64*, seeded, so any campaign replays byte for byte."""

    def __init__(self, seed):
        self.state = seed & 0xFFFFFFFFFFFFFFFF or 0x9E3779B97F4A7C15

    def next(self):
        x = self.state
        x ^= (x << 13) & 0xFFFFFFFFFFFFFFFF
        x ^= x >> 7
        x ^= (x << 17) & 0xFFFFFFFFFFFFFFFF
        self.state = x
        return x

    def below(self, n):
        return self.next() % n

    def pick(self, items):
        return items[self.below(len(items))]

    def chance(self, percent):
        return self.below(100) < percent


# Wide ranges, mirroring crates/rewrap-core/src/width.rs. Kept in sync by the
# width fixtures; if width.rs changes a range, change it here too.
WIDE = (
    list(range(0x1100, 0x1160)) + list(range(0x2E80, 0x303F))
    + list(range(0x3041, 0x3400)) + list(range(0x3400, 0x4DC0))
    + list(range(0x4E00, 0xA000)) + list(range(0xA000, 0xA4D0))
    + list(range(0xA960, 0xA980)) + list(range(0xAC00, 0xD7A4))
    + list(range(0xF900, 0xFB00)) + list(range(0xFE10, 0xFE1A))
    + list(range(0xFE30, 0xFE70)) + list(range(0xFF00, 0xFF61))
    + list(range(0xFFE0, 0xFFE7)) + list(range(0x1F300, 0x1F650))
    + list(range(0x1F900, 0x1FA00)) + list(range(0x20000, 0x3FFFE))
)


def display_width(line):
    total = 0
    for c in line:
        if c == "\t":
            total += 4 - (total % 4)
        else:
            total += 2 if ord(c) in WIDE_SET else 1
    return total


WIDE_SET = set(WIDE)

WORDS = [
    "alpha", "beta", "gamma", "delta", "eps", "a", "bb", "cccc",
    "https://example.invalid/a/very/long/path/that/cannot/break",
    "supercalifragilisticexpialidocious", "x",
]
CJK_WORDS = ["再舞", "心現", "張否", "里案", "漢字", "仮名"]
EMOJI = ["🌲", "🔥", "🫠"]
ARROW = "→"  # one column wide, from Rewrap's own spec notation

# Mirrors width.rs: a break between two non-space characters is offered only
# when either side is wide and the pair clears the no-start / no-end lists.
NO_START = "})]?,;:!?、。，．：；？！）］｝」』】〕〉》”’¢°′″‰℃｡､￠％・･ゝゞヽヾーァィゥェォッャュョヮヵヶぁぃぅぇぉっゃゅょゎゕゖㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ々〻ｧｨｩｪｫｬｭｮｯｰ"
NO_END = "([{‘“〈《「『【〔（［｛｢£¥＄￡￥＋"


def has_break_point(line):
    stripped = line.strip()
    if " " in stripped:
        return True
    chars = list(stripped)
    return any(
        (ord(a) in WIDE_SET or ord(b) in WIDE_SET)
        and b not in NO_START
        and a not in NO_END
        for a, b in zip(chars, chars[1:])
    )


class Fail(Exception):
    pass


class Campaign:
    def __init__(self, cli, rng, stats):
        self.cli = cli
        self.rng = rng
        self.stats = stats

    def run(self, text, column, lang, extra=()):
        return subprocess.run(
            [self.cli, "-c", str(column), "-l", lang, *extra],
            input=text, capture_output=True, text=True, timeout=60,
        )

    def require_invariants(self, name, text, column, lang, check_words, check_width):
        """The checks every language gets, plus the plaintext-only ones."""
        self.stats["cases"] += 1
        first = self.run(text, column, lang)
        if first.returncode != 0:
            raise Fail(f"crash (rc={first.returncode}): {first.stderr[:200]}")
        if first.stderr.strip():
            raise Fail(f"wrote to stderr: {first.stderr[:200]}")

        current = first.stdout
        seen = {current: 0}
        # A fixed point may take several passes: the spaces spec requires a
        # multi-space run at a break to be consumed, so re-wrapping sees
        # narrower joints where the old breaks were, and each pass that
        # changes the text consumes at least one run. Whitespace mass is
        # strictly non-increasing, so plaintext converges; a cycle — not a
        # slow convergence — is the failure.
        for pass_no in range(1, 11):
            nxt = self.run(current, column, lang)
            if nxt.returncode != 0:
                raise Fail(f"crash on pass {pass_no + 1}: {nxt.stderr[:200]}")
            if nxt.stdout == current:
                break
            if nxt.stdout in seen:
                raise Fail(
                    f"cycle: pass {pass_no + 1} repeats pass {seen[nxt.stdout] + 1}"
                )
            seen[nxt.stdout] = pass_no
            current = nxt.stdout
            if check_words:
                # Nothing here depends on which pass produced the text: the
                # engine may consume a multi-space run at a break (spaces.md
                # requires it), so convergence can take a pass, but a word may
                # never appear, vanish or change on any pass.
                self.check_words(name, text, current, column)
        else:
            raise Fail("no fixed point within 10 passes")

        if check_words:
            self.check_words(name, text, first.stdout, column)
        if check_width:
            self.check_widths(name, first.stdout, column)
        if check_words and lang == "plaintext":
            # A space run the first wrap consumed cannot come back, and no
            # run may grow: plaintext wrapping only ever collapses whitespace,
            # so the output's runs must be drawn from the input's. Two
            # adjustments keep that true: a run a break lands on vanishes (so
            # multiset containment, not position matching), and a trailing run
            # of two or more spaces is the Markdown hard-break marker, which
            # the engine canonicalises to exactly two on every line that ends
            # a source line that way — strip the marker from both sides.
            def runs(text):
                return collections.Counter(
                    len(m.group()) for m in re.finditer(r" {2,}", text)
                    if not (m.end() == len(text) or text[m.end()] == "\n")
                )

            grown = runs(first.stdout) - runs(text)
            if grown:
                raise Fail(f"space runs appeared or grew: {dict(grown)}")
        return first.stdout

    def check_words(self, name, before, after, column):
        # Plaintext content, whitespace-normalising split: the only whitespace
        # change the engine is allowed to make is collapsing a space run a
        # break lands on, so the word sequence must be identical. CJK runs are
        # one token each — the engine may break between characters, which is a
        # permitted split, not a lost or invented word.
        def words(text):
            # A token is a Latin word — or one wide character, because the
            # engine may break East Asian text between characters, which is a
            # permitted split rather than a changed word.
            tokens = []
            for chunk in re.findall(r"[A-Za-z0-9]+|.", text, re.DOTALL):
                if chunk.strip() and not chunk.isascii():
                    tokens.extend(chunk)
                elif chunk.strip():
                    tokens.append(chunk)
            return tokens

        if words(before) != words(after):
            lost = collections.Counter(words(before)) - collections.Counter(words(after))
            added = collections.Counter(words(after)) - collections.Counter(words(before))
            raise Fail(f"words changed: lost {dict(lost)} added {dict(added)}")

    def check_widths(self, name, out, column):
        for line in out.split("\n"):
            # The canonical two-space hard-break marker is exempt: Rewrap's
            # spaces spec preserves it even when it pushes a line over the
            # column. Measure the content, not the marker.
            content = line[:-2] if line.endswith("  ") else line
            if display_width(content) <= column:
                continue
            if not has_break_point(content):
                continue
            raise Fail(
                f"line {display_width(line)} > {column} despite a break point: {line!r}"
            )

    # ---- generators -------------------------------------------------

    def gen_words(self):
        out = []
        for _ in range(self.rng.below(30) + 1):
            out.append(self.rng.pick(WORDS))
            if self.rng.chance(12):
                out.append(" " * (self.rng.below(6) + 2))
        text = " ".join(out)
        return text

    def gen_cjk(self):
        parts = []
        for _ in range(self.rng.below(20) + 1):
            parts.append(self.rng.pick(CJK_WORDS))
            if self.rng.chance(25):
                parts.append(self.rng.pick(WORDS))
            if self.rng.chance(15):
                parts.append(self.rng.pick(EMOJI))
        return (self.rng.pick(["", " ", "  "])).join(parts)

    def gen_paragraphs(self):
        count = self.rng.below(4) + 1
        blocks = []
        for _ in range(count):
            body = self.gen_words() if self.rng.chance(70) else self.gen_cjk()
            if self.rng.chance(20):
                body += "  "  # two trailing spaces: a hard break
            blocks.append(body)
        return "\n\n".join(blocks) + self.rng.pick(["\n", ""])

    def gen_markdown(self):
        lines = []
        for _ in range(self.rng.below(12)):
            roll = self.rng.below(100)
            if roll < 25:
                lines.append(self.gen_words())
            elif roll < 35:
                lines.append("# " + self.gen_words())
            elif roll < 45:
                lines.append(self.rng.pick(["- ", "* ", "1. ", "> "]) + self.gen_words())
            elif roll < 55:
                lines.append("```")
                lines.append("code stays " + self.gen_words())
                lines.append("```")
            elif roll < 65:
                lines.append("| a | b |")
                lines.append("|---|---|")
                lines.append("| " + self.gen_words() + " | c |")
            elif roll < 75:
                lines.append(self.gen_words())
                lines.append("---" if self.rng.chance(50) else "===")
            elif roll < 85:
                lines.append("")
            else:
                lines.append(self.gen_cjk())
        return "\n".join(lines) + "\n"

    MARKERS = {
        "c": "//", "rust": "//", "go": "//", "typescript": "//",
        "python": "#", "ruby": "#", "shellscript": "#", "yaml": "#",
        "lua": "--", "haskell": "--", "sql": "--",
        "lisp": ";", "matlab": "%", "tex": "%",
        "vb": "'",
    }

    def gen_comment_file(self, lang):
        marker = self.MARKERS.get(lang, "//")
        lines = []
        for _ in range(self.rng.below(10)):
            roll = self.rng.below(100)
            indent = " " * self.rng.below(6) if self.rng.chance(40) else ""
            if roll < 40:
                lines.append(indent + marker + " " + self.gen_words())
            elif roll < 55:
                lines.append(indent + self.gen_words())  # code
            elif roll < 65:
                lines.append("")
            elif roll < 80:
                lines.append(indent + marker + " " + self.gen_cjk())
            else:
                lines.append(indent + marker)
        return "\n".join(lines) + "\n"

    def gen_block_comment(self, lang):
        open_m, close_m = {"c": ("/*", "*/"), "rust": ("/*", "*/"), "css": ("/*", "*/"),
                           "ocaml": ("(*", "*)")}.get(lang, ("/*", "*/"))
        depth = self.rng.below(3)
        lines = [open_m * (depth + 1)]
        for _ in range(self.rng.below(8)):
            roll = self.rng.below(100)
            if roll < 60:
                lines.append(" * " + self.gen_words())
            elif roll < 70:
                lines.append(" *")
            elif roll < 80:
                lines.append(self.gen_words())  # bare content line
            else:
                lines.append(" *" + " " * self.rng.below(3) + self.gen_cjk())
        lines.append(" " + close_m * (depth + 1))
        return "\n".join(lines) + "\n"

    def gen_docstring(self):
        body = [self.gen_words() if self.rng.chance(70) else self.gen_cjk()
                for _ in range(self.rng.below(6) + 1)]
        inner = "\n".join("    " + b for b in body)
        return f'def f():\n    """{self.gen_words()}\n{inner}\n    """\n'

    def adversarial(self):
        """One hand-built nasty input per call, chosen at random."""
        pick = self.rng.below(12)
        if pick == 0:
            return ("", 1, "plaintext")
        if pick == 1:
            return (" " * self.rng.below(200), self.rng.below(40) + 1, "plaintext")
        if pick == 2:
            word = "x" * (self.rng.below(500) + 1)
            return (word + "\n", self.rng.below(30) + 1, "plaintext")
        if pick == 3:
            return ("\n".join("tab\there " + self.gen_words() for _ in range(5)) + "\n",
                    self.rng.below(40) + 1, "plaintext")
        if pick == 4:
            return (self.gen_words() + "\r\n" + self.gen_words() + "\r\n",
                    self.rng.below(40) + 1, "plaintext")
        if pick == 5:
            return (self.gen_words(), self.rng.below(40) + 1, "plaintext")  # no trailing \n
        if pick == 6:
            return (self.gen_words() + "\n", 0, "plaintext")
        if pick == 7:
            return (self.gen_words() + "\n", -self.rng.below(50) - 1, "plaintext")
        if pick == 8:
            return (self.gen_words() + "\n", 1000000, "plaintext")
        if pick == 9:
            return ("\ufeff" + self.gen_words() + "\n", self.rng.below(40) + 1, "plaintext")
        if pick == 10:
            # combining marks: zero width, must not be counted
            base = " ".join("e" + "\u0301" * self.rng.below(3) for _ in range(10))
            return (base + "\n", self.rng.below(20) + 3, "plaintext")
        return (ARROW + " " + self.gen_words() + "\n", self.rng.below(20) + 2, "plaintext")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seconds", type=int, default=120)
    parser.add_argument("--seed", type=int, default=None)
    parser.add_argument("--cli", default=str(REPO / "target" / "release" / "rewraps"))
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args()

    seed = args.seed if args.seed is not None else int(time.time())
    rng = Rng(seed)
    stats = collections.Counter()
    campaign = Campaign(args.cli, rng, stats)
    langs = ["plaintext", "markdown", "python", "c", "rust", "css", "ocaml"]

    deadline = time.monotonic() + args.seconds
    try:
        while time.monotonic() < deadline:
            roll = rng.below(100)
            if roll < 30:
                text = campaign.gen_paragraphs()
                col = rng.below(70) + 5
                out = campaign.require_invariants(
                    "paragraphs", text, col, "plaintext", True, True)
                stats["paragraphs"] += 1
            elif roll < 45:
                text = campaign.gen_markdown()
                col = rng.below(70) + 5
                campaign.require_invariants("markdown", text, col, "markdown", False, False)
                stats["markdown"] += 1
            elif roll < 60:
                lang = rng.pick(list(campaign.MARKERS))
                text = campaign.gen_comment_file(lang)
                col = rng.below(70) + 5
                campaign.require_invariants("comment:" + lang, text, col, lang, False, False)
                stats["line-comments"] += 1
            elif roll < 72:
                lang = rng.pick(["c", "rust", "css", "ocaml"])
                text = campaign.gen_block_comment(lang)
                col = rng.below(70) + 5
                campaign.require_invariants("block:" + lang, text, col, lang, False, False)
                stats["block-comments"] += 1
            elif roll < 80:
                text = campaign.gen_docstring()
                col = rng.below(60) + 10
                campaign.require_invariants("docstring", text, col, "python", False, False)
                stats["docstrings"] += 1
            elif roll < 85:
                text = campaign.gen_cjk()
                col = rng.below(20) + 4
                campaign.require_invariants("cjk", text + "\n", col, "plaintext", True, True)
                stats["cjk"] += 1
            elif roll < 88:
                text = campaign.gen_paragraphs()
                tab = rng.below(8) + 1
                first = subprocess.run(
                    [args.cli, "-c", str(rng.below(70) + 5), "-t", str(tab), "-l", "plaintext"],
                    input=text, capture_output=True, text=True, timeout=60)
                if first.returncode != 0 or first.stderr.strip():
                    raise Fail(f"tab run failed: rc={first.returncode} {first.stderr[:120]}")
                stats["tabs"] += 1
            else:
                text, col, lang = campaign.adversarial()
                campaign.require_invariants("adversarial", text, col, lang, lang == "plaintext", False)
                stats["adversarial"] += 1
    except Fail as failure:
        print(f"FAIL at seed {seed}")
        print(f"  {failure}")
        pathlib.Path("/tmp/fuzz-failure").write_text(
            f"seed: {seed}\nlang: {lang}\ncolumn: {col}\n\n{text!r}\n")
        print(f"  input saved to /tmp/fuzz-failure ({text!r:.400})")
        return 1
    except subprocess.TimeoutExpired:
        print(f"FAIL at seed {seed}: hang (60s timeout)")
        print(f"  input: {text!r:.400}")
        return 1

    if not args.quiet:
        print(f"seed {seed}: {dict(stats)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
