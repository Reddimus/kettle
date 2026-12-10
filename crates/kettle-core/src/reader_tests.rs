//! Kettle's readers of history read rows through the grid's row visits
//! (`grid/rows.rs` in the engine) and never index them, so history kept in
//! another form only has to answer those. Each reader's module keeps its
//! version from before, in `legacy_readers.rs`, and compares the two on the
//! varied terminals made here: wide characters, including ones that do not
//! fit at the end of a row, soft wraps, partial wraps under left and right
//! margins, DECSCA and ISO protection, combining marks, grapheme clusters,
//! OSC 8 links (refused ones too), prompt marks, tabs, erases, scrolling
//! regions, the alternate screen, resizes and history. The output is the
//! engine's `varied_output.rs` with Kettle's additions. The comparisons turn on
//! `unbounded_cold_reads`, because the old readers index every history row,
//! cold ones included. Their ignored `*reader_timings` tests time both versions
//! (`docs/testing/coverage.md` shows how to run them).

use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::Config;
use alacritty_terminal::vte::ansi;

use crate::event::EventProxy;
use crate::term::TermSize;

/// A small xorshift generator, so a failing case can be replayed by seed.
pub(crate) struct Rng(u64);

impl Rng {
    /// Each seed starts from its own state. (`seed | 1` gave every even
    /// seed the state of the odd seed after it.) SplitMix64's mix is a
    /// bijection, so distinct seeds stay distinct, and xorshift needs a
    /// state other than zero.
    pub(crate) fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)).max(1))
    }

    /// A number below `bound`, which must not be zero.
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

const PIECES: &[&str] = &[
    // Text, words, URLs and paths for search, links and hints.
    "abc",
    "hello world",
    "x",
    "0123456789",
    "(nested [brackets] {here})",
    "https://example.com/a_(b)?q=1",
    "see www.example.org.",
    "path/to/file.rs:12",
    "10.0.0.1 deadbeefcafe",
    "foo,bar;baz",
    "  ",
    "\t",
    "a\tb",
    // Wide characters and emoji, alone and in runs that reach the edge.
    "\u{754c}",
    "\u{65e5}\u{672c}\u{8a9e}",
    "\u{1f44d}",
    "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
    "\u{1f1fa}\u{1f1f8}",
    "x\u{754c}",
    // Combining marks.
    "e\u{301}",
    "a\u{300}\u{301}\u{302}\u{303}",
    "\u{915}\u{94d}\u{937}",
    // OSC 8 links, one wide, one over a URL's text.
    "\x1b]8;id=a;https://example.com\x1b\\link\x1b]8;;\x1b\\",
    "\x1b]8;;file:///tmp/x\x1b\\path \u{754c}\x1b]8;;\x1b\\",
    "\x1b]8;;https://example.net/\x1b\\https://example.net/ok\x1b]8;;\x1b\\",
    "\x1b]8;;https://example.com/wrapped\x1b\\",
    "\x1b]8;;\x1b\\",
    // Prompt marks: the engine ignores them; Kettle's command marks follow
    // the cursor rows they leave.
    "\x1b]133;A\x07user@host ~/src $ \x1b]133;B\x07",
    "\x1b]133;C\x07",
    "\x1b]133;D;0\x07",
    // DECSCA and ISO protection, and selective erases that respect them.
    "\x1b[1\"qprot\x1b[0\"q",
    "\x1b[1\"q \u{754c} \x1b[0\"q",
    "\x1bVspa\x1bW",
    "\x1b[?K",
    "\x1b[?1K",
    // Left and right margins: wrapping inside them leaves partial wraps.
    "\x1b[?69h\x1b[3;12s",
    "\x1b[?69h\x1b[2;5s",
    "\x1b[?69l",
    // Attributes, colours and erases with a background.
    "\x1b[31m",
    "\x1b[42m",
    "\x1b[0m",
    "\x1b[1;7m",
    "\x1b[4:3m",
    "\x1b[58;5;3m",
    "\x1b[38;2;1;2;3m",
    "\x1b[44m\x1b[K\x1b[0m",
    "\x1b[45m\r\n\x1b[0m",
    // Line feeds dominate, so history fills.
    "\r\n",
    "\r\n",
    "\r\n",
    "\r\n",
    "\r\n\r\n\r\n",
    "\n",
    "\r",
    "\x08",
    // Erases and cursor movement.
    "\x1b[K",
    "\x1b[1K",
    "\x1b[2K",
    "\x1b[3X",
    "\x1b[H",
    "\x1b[5;3H",
    "\x1b[2;7H",
    "\x1b[3S",
    "\x1b[2T",
    "\x1bM",
    "\x1bD",
    "\x1bE",
    "\x1b[2;5r",
    "\x1b[r",
    "\x1b[L",
    "\x1b[M",
    "\x1b[P",
    "\x1b[@",
    // Rectangles.
    "\x1b[1;1;3;6;1;5;3;1$v",
    "\x1b[2;2;4;8;1$r",
    "\x1b[42;1;1;2;9$x",
    // Modes.
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[?2027h",
    "\x1b[?2027l",
];

/// Output that clears the screen or history, or leaves it, sent rarely so
/// that history builds up between them.
const RARE: &[&str] = &[
    "\x1b[2J",
    "\x1b[?2J",
    "\x1b[3J",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b#8",
];

/// A terminal of `columns` by `lines`.
pub(crate) fn term_with(columns: usize, lines: usize, config: Config) -> Term<EventProxy> {
    let (tx, _rx) = crossbeam_channel::unbounded();
    Term::new(
        config,
        &TermSize {
            columns,
            screen_lines: lines,
        },
        EventProxy::new(tx, Arc::new(|| {})),
    )
}

/// The shapes [`varied_term`] makes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Up to 40 by 10, with up to 200 rows of history.
    Small,
    /// Up to 200 by 35, with 2,000 rows of history and more output, so
    /// searches reach their work budgets.
    Wide,
    /// One to four columns with 1,000 rows of history, so one line can wrap
    /// across more rows than search reads at once.
    Narrow,
}

/// Feed up to `max_steps` rounds of random output to a terminal of random
/// size, resizing and scrolling the view now and then. One terminal in eight
/// is [`Shape::Wide`] and one [`Shape::Narrow`].
pub(crate) fn varied_term(rng: &mut Rng, max_steps: usize) -> Term<EventProxy> {
    let shape = match rng.below(8) {
        0 => Shape::Wide,
        1 => Shape::Narrow,
        _ => Shape::Small,
    };
    let steps = 1 + rng.below(max_steps);
    let pieces = if shape == Shape::Wide { 600 } else { 40 };
    let config = Config {
        scrolling_history: match shape {
            Shape::Small => [0, 5, 40, 200][rng.below(4)],
            Shape::Wide => 2_000,
            Shape::Narrow => 1_000,
        },
        grapheme_clustering: rng.below(2) == 0,
        // A small link budget refuses the links past it.
        hyperlink_bytes: [0, 0, 64][rng.below(3)],
        ..Config::default()
    };
    let size = |rng: &mut Rng| match shape {
        // One column too: no row there has room for a wide character.
        Shape::Small => (1 + rng.below(40), 1 + rng.below(10)),
        Shape::Wide => (60 + rng.below(140), 5 + rng.below(30)),
        Shape::Narrow => (1 + rng.below(4), 1 + rng.below(10)),
    };
    let (columns, lines) = size(rng);
    let mut term = term_with(columns, lines, config);
    let mut parser: ansi::Processor = ansi::Processor::new();

    for _ in 0..steps {
        let mut bytes = String::new();
        if rng.below(12) == 0 {
            bytes.push_str(RARE[rng.below(RARE.len())]);
        }
        for _ in 0..rng.below(pieces) {
            bytes.push_str(PIECES[rng.below(PIECES.len())]);
            match rng.below(40) {
                0..4 => bytes.push_str(&"long".repeat(rng.below(30))),
                4..8 => bytes.push_str(&"\u{754c}".repeat(rng.below(30))),
                // A line longer than search reads at once in a narrow pane.
                8 => bytes.push_str(&"y".repeat(200 + rng.below(800))),
                // A link target past the length a link may have.
                9 => {
                    bytes.push_str("\x1b]8;;https://example.com/");
                    bytes.push_str(&"z".repeat(4_100));
                    bytes.push_str("\x1b\\long target\x1b]8;;\x1b\\");
                }
                _ => (),
            }
        }
        parser.advance(&mut term, bytes.as_bytes());
        if rng.below(6) == 0 {
            let (columns, lines) = size(rng);
            term.resize(TermSize::new(columns, lines));
        }
        if rng.below(5) == 0 {
            term.scroll_display(Scroll::Delta(rng.below(12) as i32 - 3));
        }
    }

    term
}

/// Run `new` and `old` nine times each, interleaved, and give their median
/// times.
pub(crate) fn median_times<A, B>(
    mut new: impl FnMut() -> A,
    mut old: impl FnMut() -> B,
) -> (std::time::Duration, std::time::Duration) {
    let time = |f: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        f();
        start.elapsed()
    };
    let (mut news, mut olds) = (Vec::new(), Vec::new());
    for round in 0..9 {
        let mut run_new = || {
            std::hint::black_box(new());
        };
        let mut run_old = || {
            std::hint::black_box(old());
        };
        if round % 2 == 0 {
            news.push(time(&mut run_new));
            olds.push(time(&mut run_old));
        } else {
            olds.push(time(&mut run_old));
            news.push(time(&mut run_new));
        }
    }
    news.sort();
    olds.sort();
    (news[4], olds[4])
}

/// Print one timing line: the new and old medians and the change.
pub(crate) fn report(name: &str, (new, old): (std::time::Duration, std::time::Duration)) {
    eprintln!(
        "{name:<44} new {:>12.3?} old {:>12.3?} ({:+.1}%)",
        new,
        old,
        (new.as_secs_f64() / old.as_secs_f64() - 1.0) * 100.0
    );
}

/// A 200x50 pane with `history` lines of history: numbered lines, prompts
/// followed by an erase, a wrapped line every tenth, wide characters, links
/// and combining marks, and a blank line every fiftieth.
pub(crate) fn timing_term(history: usize) -> Term<EventProxy> {
    let config = Config {
        scrolling_history: history,
        ..Config::default()
    };
    let mut term = term_with(200, 50, config);
    let mut parser: ansi::Processor = ansi::Processor::new();
    let mut bytes = String::new();
    for i in 0..history + 50 {
        match i % 50 {
            0 => bytes.push_str("\r\n"),
            n if n % 10 == 3 => bytes.push_str(&format!("{i} {}\r\n", "wrapped ".repeat(60))),
            n if n % 10 == 7 => bytes.push_str(&format!(
                "{i} \u{65e5}\u{672c}\u{8a9e} caf\u{65}\u{301} (x)\r\n"
            )),
            n if n % 10 == 9 => bytes.push_str(&format!(
                "{i} \x1b]8;;https://example.com/{i}\x1b\\link\x1b]8;;\x1b\\ /src/{i}.rs:4\r\n"
            )),
            n if n % 5 == 1 => bytes.push_str(&format!("user@host ~/src/{i} $ \x1b[K\r\n")),
            _ => bytes.push_str(&format!("{i} line of output\r\n")),
        }
        if bytes.len() > 1 << 16 {
            parser.advance(&mut term, bytes.as_bytes());
            bytes.clear();
        }
    }
    parser.advance(&mut term, bytes.as_bytes());
    term
}

/// Consecutive seeds, as the differential tests use, start distinct streams.
#[test]
fn every_seed_starts_its_own_stream() {
    let firsts: std::collections::HashSet<usize> = (0..1_000)
        .map(|seed| Rng::new(seed).below(usize::MAX))
        .collect();
    assert_eq!(firsts.len(), 1_000);
}

/// The production code of every reader converted to the row visits indexes
/// no row: a reader added there reads rows the same way.
#[test]
fn readers_do_not_index_rows() {
    for (file, source) in [
        ("grid_text.rs", include_str!("grid_text.rs")),
        ("hints.rs", include_str!("hints.rs")),
        ("links.rs", include_str!("links.rs")),
        ("restore.rs", include_str!("restore.rs")),
        ("search.rs", include_str!("search.rs")),
        ("term.rs", include_str!("term.rs")),
        (
            "term/command_marks.rs",
            include_str!("term/command_marks.rs"),
        ),
    ] {
        let code = kettle_test_support::code_only(&kettle_test_support::production_source(source))
            .replace(char::is_whitespace, "");
        for indexing in ["grid()[", "grid[", "grid_mut()["] {
            assert!(!code.contains(indexing), "{file} indexes rows: {indexing}");
        }
    }
}
