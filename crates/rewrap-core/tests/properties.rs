//! Property tests: the invariants that hold for *any* input, checked against
//! thousands of generated ones.
//!
//! These are the same properties `scripts/fuzz.py` sweeps the CLI binary with,
//! but in-process and in the standard test run, so `make check` exercises
//! them on every build. The generator here is a deliberately simple xorshift
//! — seeded, so a failure names a case that replays exactly.

use rewrap_core::{File, Settings};

/// xorshift64*, matching scripts/fuzz.py, so a seed names the same stream
/// there and here.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

const WORDS: &[&str] = &[
    "alpha",
    "beta",
    "gamma",
    "delta",
    "eps",
    "a",
    "bb",
    "cccc",
    "https://example.invalid/a/very/long/path/that/cannot/break",
    "supercalifragilisticexpialidocious",
    "x",
];
const CJK: &[&str] = &["再舞", "心現", "張否", "里案", "漢字", "仮名"];

/// Plaintext only: every token is content, so the word sequence — and nothing
/// else — is what must survive a wrap.
fn gen_paragraph(rng: &mut Rng) -> String {
    let mut parts = Vec::new();
    for _ in 0..rng.below(30) + 1 {
        if rng.chance(25) {
            parts.push(rng.pick(CJK).to_string());
        } else {
            parts.push((*rng.pick(WORDS)).to_string());
        }
        if rng.chance(12) {
            parts.push(" ".repeat(rng.below(6) as usize + 2));
        }
    }
    let mut text = parts.join(" ");
    if rng.chance(15) {
        text.push_str("  ");
    }
    text
}

fn wrap(lines: &[&str], column: i32) -> Vec<String> {
    let file = File {
        language: "plaintext".into(),
        path: String::new(),
    };
    let settings = Settings {
        column,
        tab_width: 4,
        ..Default::default()
    };
    let edit = rewrap_core::rewrap(&file, &settings, &[], lines);
    if edit.is_empty() {
        lines.iter().map(|line| (*line).to_string()).collect()
    } else {
        edit.lines
    }
}

/// The token sequence survives: whitespace-normalising tokens in, same tokens
/// out. A token is a Latin word — or one wide character, because the engine
/// may break East Asian text between characters, which is a permitted split
/// rather than a changed word. The engine may also consume a space run a
/// break lands on, so this is about tokens, never spaces.
fn words(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                tokens.push(std::mem::take(&mut word));
            }
        } else if c.is_ascii_alphanumeric() {
            word.push(c);
        } else {
            if !word.is_empty() {
                tokens.push(std::mem::take(&mut word));
            }
            tokens.push(c.to_string());
        }
    }
    if !word.is_empty() {
        tokens.push(word);
    }
    tokens
}

/// Whether a line could have been broken earlier: it carries a space, or a
/// wide-character boundary the East Asian rules allow breaking at.
fn breakable(line: &str) -> bool {
    if line.trim().contains(' ') {
        return true;
    }
    let chars: Vec<char> = line.chars().collect();
    chars.windows(2).any(|pair| {
        let (a, b) = (pair[0], pair[1]);
        let wide = |c: char| Settings::default().char_width(0, c) == 2;
        (wide(a) || wide(b))
            && !"、。，．：；？！）］｝」』》”’".contains(b)
            && !"（「『【《‘“".contains(a)
    })
}

#[test]
fn plaintext_wrapping_keeps_the_words_and_reaches_a_fixed_point() {
    for seed in 1..=2000u64 {
        let mut rng = Rng::new(seed);
        let column = rng.below(70) as i32 + 5;
        let paragraphs: Vec<String> = (0..rng.below(3) + 1)
            .map(|_| gen_paragraph(&mut rng))
            .collect();
        let joined = paragraphs.join("\n\n");
        let input: Vec<&str> = joined.split('\n').collect();

        let once = wrap(&input, column);

        // Words are never lost, invented or reordered.
        let before = words(&input.join("\n"));
        let after = words(&once.join("\n"));
        assert_eq!(
            before, after,
            "seed {seed} column {column}: words changed\n{joined:?}\n-> {once:?}"
        );

        // A fixed point within a few passes; a cycle is a failure.
        let mut current = once.clone();
        let mut seen = std::collections::HashSet::new();
        seen.insert(current.join("\n"));
        for _ in 0..8 {
            let borrowed: Vec<&str> = current.iter().map(String::as_str).collect();
            let next = wrap(&borrowed, column);
            if next == current {
                break;
            }
            assert!(
                seen.insert(next.join("\n")),
                "seed {seed} column {column}: cycle\n{current:?}\n-> {next:?}"
            );
            current = next;
        }

        // No line is over the column unless it could not be broken: one
        // unbreakable word (a URL, a long identifier, CJK with no legal
        // boundary). The canonical two-space hard-break marker is exempt,
        // Rewrap's spaces spec preserves it even past the column.
        for line in &once {
            let content = line.strip_suffix("  ").unwrap_or(line);
            let width: usize = content
                .chars()
                .map(|c| Settings::default().char_width(0, c))
                .sum();
            assert!(
                width <= column as usize || !breakable(content),
                "seed {seed} column {column}: over-column line {line:?} of\n{once:?}"
            );
        }
    }
}

#[test]
fn generated_comment_files_reach_a_fixed_point() {
    const LANGS: &[&str] = &["python", "c", "rust", "lua", "haskell", "sql"];
    for seed in 1..=1500u64 {
        let mut rng = Rng::new(seed);
        let language = rng.pick(LANGS);
        let marker = match *language {
            "python" => "#",
            "lua" | "haskell" | "sql" => "--",
            _ => "//",
        };
        let column = rng.below(60) as i32 + 8;
        let mut lines = Vec::new();
        for _ in 0..rng.below(12) + 1 {
            let indent: String = " ".repeat(rng.below(5) as usize);
            match rng.below(100) {
                0..=44 => lines.push(format!("{indent}{marker} {}", gen_paragraph(&mut rng))),
                45..=59 => lines.push(format!("{indent}{}", gen_paragraph(&mut rng))),
                60..=69 => lines.push(String::new()),
                70..=79 => lines.push(format!("{indent}{marker}")),
                _ => lines.push(format!("{indent}{marker} {}", gen_paragraph(&mut rng))),
            }
        }
        let once = wrap_any(language, &lines, column);
        let mut current = once;
        let mut seen = std::collections::HashSet::new();
        seen.insert(current.join("\n"));
        for _ in 0..8 {
            let next = wrap_any(language, &current, column);
            if next == current {
                break;
            }
            assert!(
                seen.insert(next.join("\n")),
                "seed {seed} lang {language} column {column}: cycle\n{current:?}\n-> {next:?}"
            );
            current = next;
        }
    }
}

fn wrap_any<S: AsRef<str>>(language: &str, lines: &[S], column: i32) -> Vec<String> {
    let borrowed: Vec<&str> = lines.iter().map(|line| line.as_ref()).collect();
    let file = File {
        language: language.to_string(),
        path: String::new(),
    };
    let settings = Settings {
        column,
        tab_width: 4,
        ..Default::default()
    };
    let edit = rewrap_core::rewrap(&file, &settings, &[], &borrowed);
    if edit.is_empty() {
        borrowed.iter().map(|line| (*line).to_string()).collect()
    } else {
        edit.lines
    }
}

#[test]
fn block_comments_reach_a_fixed_point() {
    for seed in 1..=1500u64 {
        let mut rng = Rng::new(seed);
        let column = rng.below(60) as i32 + 8;
        let mut lines = vec![rng.pick(&["/*", "/**", "(*"]).to_string()];
        for _ in 0..rng.below(10) + 1 {
            match rng.below(100) {
                0..=59 => lines.push(format!(" * {}", gen_paragraph(&mut rng))),
                60..=69 => lines.push(" *".to_string()),
                70..=79 => lines.push(gen_paragraph(&mut rng)),
                _ => lines.push(String::from(" *")),
            }
        }
        lines.push(rng.pick(&[" */", "**)"]).to_string());
        let once = wrap_any("c", &lines, column);
        let mut current = once;
        let mut seen = std::collections::HashSet::new();
        seen.insert(current.join("\n"));
        for _ in 0..8 {
            let next = wrap_any("c", &current, column);
            if next == current {
                break;
            }
            assert!(
                seen.insert(next.join("\n")),
                "seed {seed} column {column}: cycle\n{current:?}\n-> {next:?}"
            );
            current = next;
        }
    }
}

#[test]
fn columns_zero_and_negative_unwrap_without_breaking() {
    // Column zero and below is unwrap mode, not "change nothing": lines of
    // one paragraph are joined, paragraph boundaries stay put, and nothing
    // is broken. The word sequence and the blank-line structure survive.
    for seed in 1..=200u64 {
        let mut rng = Rng::new(seed);
        let paragraphs: Vec<String> = (0..rng.below(3) + 1)
            .map(|_| gen_paragraph(&mut rng))
            .collect();
        let joined = format!("{}\n", paragraphs.join("\n\n"));
        let lines: Vec<&str> = joined.split('\n').collect();
        for column in [0, -1, -100] {
            let out = wrap(&lines, column);
            assert_eq!(
                words(&out.join("\n")),
                words(&joined),
                "seed {seed} column {column}: unwrap lost or invented words"
            );
            assert_eq!(
                out.iter().filter(|line| line.trim().is_empty()).count(),
                lines.iter().filter(|line| line.trim().is_empty()).count(),
                "seed {seed} column {column}: unwrap moved a paragraph boundary"
            );
        }
    }
}

#[test]
fn a_wider_column_never_wraps_earlier() {
    // Monotonicity: what fits at 40 must fit at 41. A cheap necessary
    // condition: the first output line at a wider column is never shorter
    // than at a narrower one, for the same input.
    for seed in 1..=500u64 {
        let mut rng = Rng::new(seed);
        let text = gen_paragraph(&mut rng);
        let lines: Vec<&str> = text.split('\n').collect();
        let narrow = wrap(&lines, 20);
        let wide = wrap(&lines, 21);
        let first = |lines: &[String]| -> usize {
            lines[0]
                .strip_suffix("  ")
                .unwrap_or(&lines[0])
                .chars()
                .count()
        };
        assert!(
            first(&wide) >= first(&narrow),
            "seed {seed}: column 21 produced a shorter first line than column 20\n{narrow:?}\nvs {wide:?}"
        );
    }
}
