//! Varied terminal output for tests that read the same grid two ways: wide
//! characters, including ones that do not fit at the end of a row, soft
//! wraps, partial wraps under left and right margins, DECSCA and ISO
//! protection, combining marks, grapheme clusters, OSC 8 links, tabs,
//! erases, scrolling regions, the alternate screen, resizes and history.

use crate::event::VoidListener;
use crate::grid::Scroll;
use crate::term::test::TermSize;
use crate::term::{Config, Term};
use crate::vte::ansi;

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
    // Text, words and brackets for semantic and bracket search.
    "abc",
    "hello world",
    "x",
    "0123456789",
    "(nested [brackets] {here})",
    "<a href>",
    "path/to/file.rs:12",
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
    // OSC 8 links.
    "\x1b]8;id=a;https://example.com\x1b\\link\x1b]8;;\x1b\\",
    "\x1b]8;;file:///tmp/x\x1b\\path \u{754c}\x1b]8;;\x1b\\",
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

/// Feed up to `max_steps` rounds of random output to a terminal of random
/// size, resizing and scrolling the view now and then.
pub(crate) fn varied_term(rng: &mut Rng, max_steps: usize) -> Term<VoidListener> {
    let steps = 1 + rng.below(max_steps);
    let config = Config {
        scrolling_history: [0, 5, 40, 200][rng.below(4)],
        grapheme_clustering: rng.below(2) == 0,
        ..Config::default()
    };
    // One column too: no row there has room for a wide character.
    let size = TermSize::new(1 + rng.below(40), 1 + rng.below(10));
    let mut term = Term::new(config, &size, VoidListener);
    let mut parser: ansi::Processor = ansi::Processor::new();

    for _ in 0..steps {
        let mut bytes = String::new();
        if rng.below(12) == 0 {
            bytes.push_str(RARE[rng.below(RARE.len())]);
        }
        for _ in 0..rng.below(40) {
            bytes.push_str(PIECES[rng.below(PIECES.len())]);
            match rng.below(10) {
                0 => bytes.push_str(&"long".repeat(rng.below(30))),
                1 => bytes.push_str(&"\u{754c}".repeat(rng.below(30))),
                _ => (),
            }
        }
        parser.advance(&mut term, bytes.as_bytes());
        if rng.below(6) == 0 {
            term.resize(TermSize::new(1 + rng.below(40), 1 + rng.below(10)));
        }
        if rng.below(5) == 0 {
            term.scroll_display(Scroll::Delta(rng.below(12) as i32 - 3));
        }
    }

    term
}
