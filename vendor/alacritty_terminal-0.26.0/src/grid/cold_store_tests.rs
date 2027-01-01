//! The cold store against the grid without it.
//!
//! The differential test feeds the same random output, resizes, view scrolls,
//! line-cap changes, clears and alternate-screen switches to a terminal whose
//! grids keep all history in the ring (the oracle) and to one whose grids
//! keep a cold store with a tiny hot ring and tiny caps (the model), and
//! after every step requires that both hold the same rows, row counts,
//! document rows, view and cursor, that every row reader of the model agrees
//! with the oracle's rows, and that both charge the same OSC 8 link bytes,
//! except where the design's section 5.13 lets the store give charges back
//! earlier. The unit tests below it check the store's parts directly.

use std::cmp::min;
use std::collections::HashMap;
use std::ops::ControlFlow;

use super::cold::codec::Caps;
use super::cold::store::ColdStore;
use super::storage::{ColdConfig, with_cold_config};
use super::*;

use crate::event::VoidListener;
use crate::index::{Column, Line};
use crate::term::cell::{Cell, HYPERLINK_OVERHEAD_BYTES};
use crate::term::test::TermSize;
use crate::term::{Config, Term};
use crate::vte::ansi;

/// xorshift64 from a SplitMix64-mixed seed: every seed has its own stream.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)).max(1))
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number below `bound` (0 when `bound` is 0).
    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next() % bound as u64) as usize
        }
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.below(den) < num
    }

    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }
}

/// Seeds for the differential test; `COLD_MODEL_SEEDS` raises it.
fn seeds(default: u64) -> u64 {
    std::env::var("COLD_MODEL_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

const TEXT: &[&str] = &[
    "abc",
    "hello world",
    "x",
    "0123456789",
    "(nested [brackets] {here})",
    "  ",
    "\t",
    "a\tb",
    "\u{754c}",
    "\u{65e5}\u{672c}\u{8a9e}",
    "\u{1f44d}",
    "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
    "\u{1f1fa}\u{1f1f8}",
    "x\u{754c}",
    "e\u{301}",
    "a\u{300}\u{301}\u{302}\u{303}",
    "\u{915}\u{94d}\u{937}",
];

const CONTROLS: &[&str] = &[
    "\x1b[31m",
    "\x1b[42m",
    "\x1b[0m",
    "\x1b[1;7m",
    "\x1b[4:3m",
    "\x1b[58;5;3m",
    "\x1b[58;2;1;2;3m",
    "\x1b[38;2;10;20;30m",
    "\x1b[9;53m",
    "\x1b[44m\x1b[K\x1b[0m",
    "\x1b[45m\r\n\x1b[0m",
    "\x1b[1\"qprot\x1b[0\"q",
    "\x1b[1\"q \u{754c} \x1b[0\"q",
    "\x1bVspa\x1bW",
    "\x1b[?K",
    "\x1b[?1K",
    "\x1b[?69h\x1b[3;12s",
    "\x1b[?69h\x1b[2;5s",
    "\x1b[?69l",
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
    "\x1b[3P",
    "\x1b[@",
    "\x1b[A",
    "\x1b[2A",
    "\x1b[B",
    "\x1b[C",
    "\x1b[1;1;3;6;1;5;3;1$v",
    "\x1b[2;2;4;8;1$r",
    "\x1b[1;1;1;1;1$r",
    "\x1b[42;1;1;2;9$x",
    "\x1b[1;1;2;5$z",
    "\x1b[2*x\x1b[1;1;3;9;4$r\x1b[0*x",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[?2027h",
    "\x1b[?2027l",
    "\x08",
    "\r",
    "\n",
];

/// Output that clears history or switches screens: sent rarely.
const RARE: &[&str] = &[
    "\x1b[2J",
    "\x1b[3J",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?1047h",
    "\x1b[?1047l",
    "\x1b[?47h",
    "\x1b[?47l",
    "\x1b#8",
    "\x1bc",
];

/// What a run reached, summed over its terminals' stores.
#[derive(Clone, Copy, Debug, Default)]
struct Reach {
    steps: u64,
    cold_rows_seen: u64,
    view_in_cold: u64,
    width_changes_with_cold: u64,
    stats: super::cold::store::Stats,
}

impl Reach {
    fn add(&mut self, other: &Reach) {
        self.steps += other.steps;
        self.cold_rows_seen += other.cold_rows_seen;
        self.view_in_cold += other.view_in_cold;
        self.width_changes_with_cold += other.width_changes_with_cold;
        self.stats.add(&other.stats);
    }
}

/// One run's two terminals and their parsers.
struct Pair {
    oracle: Term<VoidListener>,
    model: Term<VoidListener>,
    oracle_parser: ansi::Processor,
    model_parser: ansi::Processor,
    config: Config,
    /// Links are budgeted tightly. Such runs leave out what makes the
    /// oracle's ring keep rows that left the grid, with their link charges,
    /// until it reuses them (clears, a lower line cap, and changes to the
    /// screen's lines: design section 5.13), so both charge the same bytes,
    /// keep the same links and refuse the same.
    tight_links: bool,
    /// The model's hot ring bound.
    hot: usize,
    seed: u64,
    step: usize,
}

impl Pair {
    fn new(rng: &mut Rng, seed: u64) -> Self {
        let tight_links = rng.chance(1, 3);
        let config = Config {
            scrolling_history: [3, 10, 40, 200, 600, 3000][rng.below(6)],
            grapheme_clustering: rng.chance(1, 2),
            hyperlink_bytes: if tight_links { rng.range(200, 4000) } else { 0 },
            ..Config::default()
        };
        let size = TermSize::new(rng.range(2, 80), rng.range(1, 20));
        let caps = if rng.chance(1, 4) {
            Caps::PRODUCT
        } else {
            Caps {
                block_text: rng.range(1, 600),
                block_attr: rng.range(1, 2000),
                block_layout: rng.range(1, 600),
                block_records: rng.range(1, 40),
                seg_cells: rng.range(1, 400),
                seg_text: rng.range(1, 400),
            }
        };
        let hot = rng.range(1, 8);
        let cold = ColdConfig {
            hot: Some(hot),
            caps,
        };
        let oracle = with_cold_config(None, || Term::new(config.clone(), &size, VoidListener));
        let model = with_cold_config(Some(cold), || {
            Term::new(config.clone(), &size, VoidListener)
        });
        assert!(model.grid().keeps_cold_history());
        assert!(!oracle.grid().keeps_cold_history());
        Self {
            oracle,
            model,
            oracle_parser: ansi::Processor::new(),
            model_parser: ansi::Processor::new(),
            config,
            tight_links,
            hot,
            seed,
            step: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.oracle_parser.advance(&mut self.oracle, bytes);
        self.model_parser.advance(&mut self.model, bytes);
    }

    fn both(&mut self, f: impl Fn(&mut Term<VoidListener>)) {
        f(&mut self.oracle);
        f(&mut self.model);
    }

    fn ctx(&self) -> String {
        format!("seed {} step {}", self.seed, self.step)
    }
}

/// A random step's output.
fn output(rng: &mut Rng, pair: &Pair) -> String {
    let columns = pair.model.columns();
    let mut out = String::new();
    let pieces = rng.range(1, 30);
    for _ in 0..pieces {
        match rng.below(20) {
            0..=6 => out.push_str(TEXT[rng.below(TEXT.len())]),
            7..=9 => out.push_str(CONTROLS[rng.below(CONTROLS.len())]),
            10..=13 => out.push_str("\r\n"),
            14 => {
                // A long line that wraps, ASCII or wide.
                let piece = if rng.chance(1, 2) { "long" } else { "\u{754c}" };
                out.push_str(&piece.repeat(rng.range(1, 3 * columns)));
            }
            15 => {
                // A line padded with typed spaces.
                out.push_str("pad");
                out.push_str(&" ".repeat(rng.range(1, 2 * columns + 2)));
                out.push_str("\r\n");
            }
            16 => {
                // An erased continuation row.
                out.push_str(&"e".repeat(columns + rng.range(1, columns)));
                out.push_str("\x1b[2K\r\n");
            }
            17 if rng.chance(1, 2) => {
                // Rewrite rows near the top, where a wide character over
                // the first cell clears a leading spacer on `Line(-1)`, and
                // end a line with a wide character at the compacted edge.
                out.push_str(
                    ["\x1b[Hx\u{754c}", "\x1b[H\u{754c}", "\x1b[2;3Hrw\x1b[K"][rng.below(3)],
                );
                out.push_str(["ab\u{754c}\r\n", "\u{754c}x\x1b[K\r\n", ""][rng.below(3)]);
            }
            17 => {
                // A wide character into the last column, then DECCARA on
                // a wide cell alone, or DCH on a wrapped row.
                out.push_str(&format!("\x1b[{}G\u{754c}\u{754c}", columns));
                match rng.below(3) {
                    0 => out.push_str("\x1b[1;1;1;1;1$r"),
                    1 => out.push_str("\x1b[A\x1b[2P\x1b[B"),
                    _ => (),
                }
            }
            18 => {
                // An OSC 8 link with an explicit id (generated ids differ
                // between the two terminals).
                let id = rng.below(12);
                let uri = rng.below(if pair.tight_links { 40 } else { 8 });
                out.push_str(&format!(
                    "\x1b]8;id=l{id};https://example.com/{uri}\x1b\\link{id}\x1b]8;;\x1b\\"
                ));
            }
            _ => out.push_str(&"word ".repeat(rng.range(1, 6))),
        }
    }
    out
}

/// A line many times longer than the hot ring, complete or still open (the
/// cursor on it), then a small pull that cuts it, and sometimes more output
/// on it (made irregular now and then by DCH on a wrapped row) and a column
/// change.
fn long_line(rng: &mut Rng, pair: &mut Pair) {
    let columns = pair.model.columns();
    let rows = 20 * pair.hot + rng.below(10);
    let open = rng.chance(1, 2);
    let mut text = String::from("\r\n");
    text.push_str(&"q".repeat(columns * rows - rng.below(columns)));
    if !open {
        text.push_str("\r\n");
    }
    pair.feed(text.as_bytes());
    compare(pair, false);
    let lines = pair.model.screen_lines() + rng.range(1, 2);
    pair.both(|t| t.resize(TermSize::new(columns, lines)));
    compare(pair, false);
    if rng.chance(2, 3) {
        let mut more = "r".repeat(columns * (pair.hot + rng.below(4)));
        if rng.chance(1, 3) {
            more.push_str("\x1b[A\x1b[3G\x1b[2P\x1b[B");
        }
        more.push_str(&"s".repeat(rng.below(3 * columns)));
        more.push_str("\r\n");
        pair.feed(more.as_bytes());
        compare(pair, false);
    }
    if rng.chance(1, 2) {
        let columns = rng.range(2, 80);
        let lines = pair.model.screen_lines();
        pair.both(|t| t.resize(TermSize::new(columns, lines)));
    }
}

/// One random step: output, or a resize, a view scroll, a line-cap change,
/// a clear or a switch of screens.
fn step(rng: &mut Rng, pair: &mut Pair, reach: &mut Reach) {
    pair.step += 1;
    let cold_before = pair
        .model
        .primary_grid()
        .cold_store()
        .map_or(0, ColdStore::rows);
    match rng.below(40) {
        7 if !pair.tight_links && rng.chance(1, 3) => long_line(rng, pair),
        0..=2 => {
            let lines = if pair.tight_links {
                pair.model.screen_lines()
            } else {
                rng.range(1, 20)
            };
            let columns = rng.range(2, 80);
            let size = || TermSize::new(columns, lines);
            let width_change = columns != pair.model.columns();
            if width_change && cold_before > 0 {
                reach.width_changes_with_cold += 1;
            }
            if rng.chance(1, 3) {
                let pull = rng.below(6);
                pair.both(|t| t.resize_pulling_history(size(), pull));
            } else {
                pair.both(|t| t.resize(size()));
            }
        }
        3..=4 => {
            let scroll = match rng.below(6) {
                0 => Scroll::PageUp,
                1 => Scroll::PageDown,
                2 => Scroll::Top,
                3 => Scroll::Bottom,
                _ => Scroll::Delta(rng.below(40) as i32 - 15),
            };
            pair.both(|t| t.scroll_display(scroll));
        }
        5 if !pair.tight_links => {
            // A line-cap change, as Kettle's byte budget makes them.
            let mut config = pair.config.clone();
            config.scrolling_history = [3, 10, 40, 200, 600, 3000][rng.below(6)];
            if rng.chance(1, 2) {
                pair.both(|t| t.set_options(config.clone()));
            } else {
                pair.both(|t| t.set_options_preserving_history(config.clone()));
            }
            pair.config = config;
        }
        6 => {
            let rare = RARE[rng.below(RARE.len())];
            let clears = rare == "\x1b[3J" || rare == "\x1bc";
            if clears && pair.tight_links {
                return;
            }
            pair.feed(rare.as_bytes());
        }
        _ => {
            let out = output(rng, pair);
            pair.feed(out.as_bytes());
        }
    }
    reach.steps += 1;
}

/// Whether two cells are the same, links compared by id and address.
fn same_cell(a: &Cell, b: &Cell) -> bool {
    a == b
        && match (a.hyperlink(), b.hyperlink()) {
            (Some(x), Some(y)) => x.id() == y.id() && x.uri() == y.uri(),
            (None, None) => true,
            _ => false,
        }
}

fn assert_same_row(a: &Row<Cell>, b: &Row<Cell>, what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: row length");
    for column in 0..a.len() {
        let (x, y) = (&a[Column(column)], &b[Column(column)]);
        assert!(
            same_cell(x, y),
            "{what} column {column}:\n oracle {x:?}\n model  {y:?}"
        );
    }
}

/// Every row and count of `model` against `oracle`, and every reader of
/// `model` against `oracle`'s rows.
fn compare_grids(oracle: &Grid<Cell>, model: &Grid<Cell>, ctx: &str, full: bool) {
    assert_eq!(oracle.screen_lines(), model.screen_lines(), "{ctx}: lines");
    assert_eq!(oracle.columns(), model.columns(), "{ctx}: columns");
    assert_eq!(
        oracle.history_size(),
        model.history_size(),
        "{ctx}: history"
    );
    assert_eq!(
        oracle.display_offset(),
        model.display_offset(),
        "{ctx}: offset"
    );
    assert_eq!(
        oracle.history_origin(),
        model.history_origin(),
        "{ctx}: origin"
    );
    assert_eq!(oracle.cursor.point, model.cursor.point, "{ctx}: cursor");
    assert_eq!(
        oracle.cursor.input_needs_wrap, model.cursor.input_needs_wrap,
        "{ctx}: wrap pending"
    );
    assert_eq!(
        oracle.saved_cursor.point, model.saved_cursor.point,
        "{ctx}: saved cursor"
    );

    if let Some(store) = model.cold_store()
        && !store.is_empty()
    {
        assert!(model.hot_history_rows() >= 1, "{ctx}: Line(-1) is cold");
    }

    let top = oracle.topmost_line();
    let bottom = oracle.bottommost_line();
    // The rows in and near the view come from the window, not the arena.
    let fallback = model.cold_fallback_reads();
    let view_top = Line(-(model.display_offset() as i32));
    for line in view_top.0..view_top.0 + model.screen_lines() as i32 {
        assert_same_row(
            &oracle[Line(line)],
            &model[Line(line)],
            &format!("{ctx}: view {line}"),
        );
    }
    assert_eq!(
        fallback,
        model.cold_fallback_reads(),
        "{ctx}: the view read the arena"
    );

    // Every row through the visitor, oldest first.
    let mut expected = top.0;
    let _ = model.visit_rows(.., |line, row| {
        assert_eq!(line.0, expected, "{ctx}: visit order");
        expected += 1;
        assert_same_row(&oracle[line], row, &format!("{ctx}: visit {}", line.0));
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(expected, bottom.0 + 1, "{ctx}: visit count");

    // Row ends, written ends and clear rows, through the layout records.
    for line in (top.0..=bottom.0).map(Line) {
        assert_eq!(
            oracle.row_end(line),
            model.row_end(line),
            "{ctx}: row_end {}",
            line.0
        );
        assert_eq!(
            oracle.row_occupied(line),
            model.row_occupied(line),
            "{ctx}: row_occupied {}",
            line.0
        );
        assert_eq!(
            oracle.row_is_clear(line),
            model.row_is_clear(line),
            "{ctx}: row_is_clear {}",
            line.0
        );
    }
    assert!(
        oracle.row_ends(..).eq(model.row_ends(..)),
        "{ctx}: row_ends"
    );
    assert!(
        oracle.row_ends(..).rev().eq(model.row_ends(..).rev()),
        "{ctx}: row_ends rev"
    );

    if full {
        // Newest first, and by `Index<Line>` (the arena) and `with_row`.
        let mut expected = bottom.0;
        let _ = model.visit_rows_rev(.., |line, row| {
            assert_eq!(line.0, expected, "{ctx}: visit_rev order");
            expected -= 1;
            assert_same_row(&oracle[line], row, &format!("{ctx}: visit_rev {}", line.0));
            ControlFlow::<()>::Continue(())
        });
        // Ranges that start and end inside blocks, both ways.
        for start in (top.0..=bottom.0).step_by(7) {
            let end = min(start + 9, bottom.0);
            let expected: Vec<i32> = (start..=end).rev().collect();
            let mut seen = Vec::new();
            let _ = model.visit_rows_rev(Line(start)..=Line(end), |line, row| {
                assert_same_row(&oracle[line], row, &format!("{ctx}: range_rev {}", line.0));
                seen.push(line.0);
                ControlFlow::<()>::Continue(())
            });
            assert_eq!(seen, expected, "{ctx}: range_rev lines");
            seen.clear();
            let _ = model.visit_rows(Line(start)..=Line(end), |line, row| {
                assert_same_row(&oracle[line], row, &format!("{ctx}: range {}", line.0));
                seen.push(line.0);
                ControlFlow::<()>::Continue(())
            });
            assert_eq!(seen.len(), expected.len(), "{ctx}: range lines");
        }
        // Indexing every row reads cold rows through the arena, past its
        // bound.
        super::cold::store::UNBOUNDED_ARENA.with(|u| u.set(true));
        for line in (top.0..=bottom.0).map(Line) {
            assert_same_row(
                &oracle[line],
                &model[line],
                &format!("{ctx}: index {}", line.0),
            );
            model.with_row(line, |row| {
                assert_same_row(&oracle[line], row, &format!("{ctx}: with_row {}", line.0));
            });
        }
        super::cold::store::UNBOUNDED_ARENA.with(|u| u.set(false));
    }
}

fn compare(pair: &Pair, full: bool) {
    let ctx = pair.ctx();
    assert_eq!(pair.oracle.mode(), pair.model.mode(), "{ctx}: modes");
    compare_grids(
        pair.oracle.grid(),
        pair.model.grid(),
        &format!("{ctx} active"),
        full,
    );
    compare_grids(
        pair.oracle.primary_grid(),
        pair.model.primary_grid(),
        &format!("{ctx} primary"),
        full,
    );
    let (oracle, model) = (
        pair.oracle.hyperlink_budget().used(),
        pair.model.hyperlink_budget().used(),
    );
    // Each terminal charges exactly the links its cells hold: the store
    // keeps none past the last live cold cell that holds it.
    assert_eq!(
        oracle,
        held_charge(&pair.oracle),
        "{ctx}: oracle's own charge"
    );
    assert_eq!(model, held_charge(&pair.model), "{ctx}: model's own charge");
    if pair.tight_links {
        assert_eq!(oracle, model, "{ctx}: link charge");
    }
}

/// The bytes the links held by `term`'s cells charge: every cell of its
/// ring buffers (hidden rows too, which keep their cells until reused),
/// every live cold row, and the templates; each allocation once.
fn held_charge(term: &Term<VoidListener>) -> usize {
    let mut links = HashMap::new();
    let mut hold = |cell: &Cell| {
        if let Some(link) = cell.hyperlink()
            && !link.is_refused()
        {
            links.insert(
                link.allocation(),
                link.id().len() + link.uri().len() + HYPERLINK_OVERHEAD_BYTES,
            );
        }
    };
    let (grids, cells) = term.link_holders();
    for cell in cells {
        hold(cell);
    }
    for grid in grids {
        for row in grid.buffer_rows() {
            for cell in row {
                hold(cell);
            }
        }
        if let Some(store) = grid.cold_store() {
            let _ = store.visit(store.base()..store.end(), false, |_, row| {
                for cell in row {
                    hold(cell);
                }
                ControlFlow::<()>::Continue(())
            });
        }
    }
    links.values().sum()
}

fn run(seed: u64, steps: usize) -> Reach {
    let mut rng = Rng::new(seed);
    let mut pair = Pair::new(&mut rng, seed);
    let mut reach = Reach::default();
    for _ in 0..steps {
        step(&mut rng, &mut pair, &mut reach);
        let full = pair.step % 16 == 0;
        compare(&pair, full);
        if full {
            for grid in [pair.model.grid(), pair.model.primary_grid()] {
                if let Some(store) = grid.cold_store() {
                    store.check_invariants();
                }
            }
        }
        let grid = pair.model.primary_grid();
        let cold = grid.cold_store().map_or(0, ColdStore::rows);
        reach.cold_rows_seen += cold;
        if cold > 0 && grid.display_offset() > grid.hot_history_rows() {
            reach.view_in_cold += 1;
        }
    }
    for grid in [pair.model.grid(), pair.model.primary_grid()] {
        reach.stats.add(&grid.cold_stats());
    }
    reach
}

/// The grid with the cold store against the grid without it, on random
/// output, resizes, view scrolls, line caps, clears, links and screens.
#[test]
fn the_cold_store_matches_the_grid_without_it() {
    let seeds = seeds(48);
    let mut total = Reach::default();
    for seed in 0..seeds {
        total.add(&run(seed, 300));
    }
    // Floors well below what the default seeds reach, so that a change to
    // the generator that stops reaching the store fails loudly.
    let s = &total.stats;
    eprintln!("{total:?}");
    // Floors are for the default 48 seeds; other counts scale them.
    let floor = |value: u64, min: u64, what: &str| {
        let min = min * seeds / 48;
        assert!(value >= min, "{what}: {value} below {min}");
    };
    floor(total.steps, 10_000, "steps");
    floor(s.rows_pushed, 20_000, "rows pushed cold");
    floor(s.blocks_sealed, 2_000, "blocks sealed");
    floor(s.rows_evicted, 2_000, "cold rows evicted");
    floor(s.head_trims, 100, "head trims");
    floor(s.records_promoted, 500, "records promoted");
    floor(s.reflows, 100, "cold reflows");
    floor(s.irregular_lines, 50, "irregular lines");
    floor(s.links_dropped, 50, "links dropped");
    floor(s.epochs, 5, "partial-wrap epochs");
    floor(total.view_in_cold, 200, "steps with the view in cold rows");
    floor(
        total.width_changes_with_cold,
        100,
        "width changes with cold rows",
    );
    floor(s.compact_rows, 10_000, "rows pushed in compact form");
    floor(s.window_rows, 15_000, "rows the view window decoded");
    floor(s.rows_cut, 100, "rows promoted by cutting a line");
    floor(s.regrown_rows, 200, "rows of cut lines encoded again");
}

// ------------------------------------------------------------ unit tests

/// A terminal without a cold store and one with a hot ring of `hot` rows,
/// both `columns` by `lines` with `history` rows of history.
fn terms(
    columns: usize,
    lines: usize,
    history: usize,
    hot: usize,
    caps: Caps,
) -> (Term<VoidListener>, Term<VoidListener>) {
    let config = Config {
        scrolling_history: history,
        hyperlink_bytes: 0,
        ..Config::default()
    };
    let size = TermSize::new(columns, lines);
    let oracle = with_cold_config(None, || Term::new(config.clone(), &size, VoidListener));
    let model = with_cold_config(
        Some(ColdConfig {
            hot: Some(hot),
            caps,
        }),
        || Term::new(config.clone(), &size, VoidListener),
    );
    (oracle, model)
}

fn feed(terms: &mut (Term<VoidListener>, Term<VoidListener>), bytes: &str) {
    let mut parser: ansi::Processor = ansi::Processor::new();
    parser.advance(&mut terms.0, bytes.as_bytes());
    let mut parser: ansi::Processor = ansi::Processor::new();
    parser.advance(&mut terms.1, bytes.as_bytes());
}

fn same(terms: &(Term<VoidListener>, Term<VoidListener>), what: &str) {
    compare_grids(terms.0.grid(), terms.1.grid(), what, true);
    compare_grids(terms.0.primary_grid(), terms.1.primary_grid(), what, true);
    assert_eq!(
        held_charge(&terms.1),
        terms.1.hyperlink_budget().used(),
        "{what}"
    );
}

fn store(term: &Term<VoidListener>) -> &ColdStore {
    term.primary_grid().cold_store().expect("a cold store")
}

const TINY: Caps = Caps {
    block_text: 40,
    block_attr: 200,
    block_layout: 60,
    block_records: 3,
    seg_cells: 24,
    seg_text: 24,
};

#[test]
fn rows_past_the_hot_ring_go_cold_and_read_back() {
    let mut t = terms(10, 3, 1000, 4, Caps::PRODUCT);
    let text: String = (0..40).map(|i| format!("line {i}\r\n")).collect();
    feed(&mut t, &text);
    same(&t, "plain");
    let grid = t.1.grid();
    assert_eq!(grid.hot_history_rows(), 4);
    assert_eq!(store(&t.1).rows() as usize, grid.history_size() - 4);
    // Hot rows are compact as history rows were before the store; the
    // screen's store their full width.
    for line in grid.ring_top_line().0..0 {
        let row = &grid[Line(line)];
        assert!(row.capacity() < row.len(), "hot row {line} is not compact");
    }
    for line in 0..grid.screen_lines() as i32 {
        assert_eq!(grid[Line(line)].capacity(), 10, "screen row {line}");
    }
    // The ring holds no more than the screen and the hot rows, each as the
    // grid without the store holds its newest history rows.
    let (oracle, model) = (t.0.grid(), t.1.grid());
    for line in grid.ring_top_line().0..0 {
        assert_eq!(
            oracle[Line(line)].capacity(),
            model[Line(line)].capacity(),
            "hot row {line}"
        );
    }
}

/// Rows written over in history, or pulled onto the screen, rewritten and
/// scrolled back, are compacted again and leave the ring in that form, wide
/// characters and leading spacers at the compacted edge included.
#[test]
fn rewritten_and_recompacted_rows_go_cold_as_the_grid() {
    let mut t = terms(10, 4, 1000, 2, TINY);
    feed(
        &mut t,
        "ab\u{754c}\r\n\u{754c}x\x1b[K\r\nwide at the \u{754c}\u{754c}\r\n",
    );
    feed(&mut t, "123456789\u{754c}tail\r\n");
    same(&t, "edges");
    // Pull rows back, rewrite part of them, and scroll them into history.
    for size in [(10, 9), (10, 4)] {
        t.0.resize(TermSize::new(size.0, size.1));
        t.1.resize(TermSize::new(size.0, size.1));
        feed(&mut t, "\x1b[H\x1b[3Crw\x1b[2;1H\u{754c}\x1b[3;9H\u{754c}");
        same(&t, "rewritten");
        feed(&mut t, &"\r\n".repeat(6));
        same(&t, "recompacted");
    }
    // A wide character written over the screen's first cell clears the
    // leading spacer it left on `Line(-1)`, a history row.
    feed(
        &mut t,
        "\x1b[4;1H0123456789\u{754c}more\r\n\r\n\r\n\x1b[Hx\u{754c}",
    );
    same(&t, "history write");
    feed(&mut t, &"\r\n".repeat(8));
    same(&t, "after");
    assert!(t.1.primary_grid().cold_stats().rows_pushed > 12);
}

#[test]
fn wrapped_wide_padded_linked_and_irregular_lines_go_cold() {
    let mut t = terms(8, 2, 1000, 2, TINY);
    feed(&mut t, "abcdefghijklmnopqrstuvwxyz\r\n");
    feed(
        &mut t,
        "\u{754c}\u{754c}\u{754c}x\u{754c}\u{754c}\u{754c}\u{754c}\r\n",
    );
    feed(&mut t, "pad            \r\n");
    feed(
        &mut t,
        "\x1b]8;id=a;https://example.com/a\x1b\\linked text here\x1b]8;;\x1b\\\r\n",
    );
    // DCH on a wrapped row moves its WRAPLINE: the line is irregular.
    feed(&mut t, "0123456789abcdef\x1b[A\x1b[3G\x1b[2P\x1b[B\r\n");
    // An erased continuation row, and a wide character at the edge.
    feed(&mut t, "eeeeeeeeeee\x1b[2K\r\n\x1b[8G\u{754c}\r\n");
    feed(&mut t, &"\r\n".repeat(6));
    same(&t, "shapes");
    let stats = t.1.primary_grid().cold_stats();
    assert!(stats.rows_pushed >= 12, "{stats:?}");
    assert!(stats.irregular_lines >= 1, "{stats:?}");
    assert!(stats.blocks_sealed >= 3, "{stats:?}");
}

#[test]
fn counting_wrapped_cells_stops_before_unrelated_cold_lines() {
    let mut t = terms(8, 2, 1000, 2, TINY);
    feed(
        &mut t,
        "abcdefgh\r\n0123456789abcdef\x1b[A\x1b[3G\x1b[2P\x1b[B\r\n",
    );
    feed(&mut t, &"abcdefgh\r\n".repeat(100));
    t.1.resize(TermSize::new(4, 2));
    let store = store(&t.1);
    let before = store.stats().blocks_decoded;
    assert_eq!(store.wrapped_cells(0..1), 4);
    assert_eq!(store.wrapped_cells(1..3), 8);
    assert_eq!(store.stats().blocks_decoded, before);
}

#[test]
fn eviction_cuts_into_the_oldest_line() {
    let mut t = terms(6, 2, 10, 2, TINY);
    // A line of 8 rows, then single rows that push it out row by row.
    feed(&mut t, &"x".repeat(48));
    feed(&mut t, "\r\n");
    for i in 0..12 {
        feed(&mut t, &format!("{i}\r\n"));
        same(&t, &format!("row {i}"));
    }
    let stats = t.1.primary_grid().cold_stats();
    assert!(stats.head_trims >= 4, "{stats:?}");
    assert_eq!(t.0.grid().history_origin(), t.1.grid().history_origin());
}

/// At the line cap every line feed evicts the oldest line. A block's layout
/// stays parsed across those evictions: parsing it again for each one walks
/// every record in the block, for each row of output.
#[test]
fn eviction_at_the_line_cap_parses_a_block_once() {
    let mut t = terms(20, 2, 600, 8, Caps::PRODUCT);
    for i in 0..3_000 {
        feed(&mut t, &format!("{i}\r\n"));
        if i % 500 == 499 {
            same(&t, &format!("line {i}"));
            store(&t.1).check_invariants();
        }
    }
    let stats = store(&t.1).stats();
    assert!(stats.rows_evicted >= 2_000, "{stats:?}");
    assert!(
        stats.layouts_parsed <= 2 * stats.blocks_sealed,
        "a parse per evicted row: {stats:?}"
    );
}

/// Each output row advances a pinned window through full history. Repeated
/// reads of the same blocks must stay within the layout and decode budgets.
#[test]
fn a_view_pinned_to_the_top_reads_each_new_row_alone() {
    let cases: [(&str, usize, usize, Caps, bool); 3] = [
        ("a long line", 100, 1_500, Caps::PRODUCT, true),
        ("a long line in small blocks", 20, 300, TINY, true),
        ("short lines", 80, 300, Caps::PRODUCT, false),
    ];
    let lines = 4;
    let mut costly = Vec::new();
    for (what, columns, history, caps, long) in cases {
        let mut t = terms(columns, lines, history, 8, caps);
        let fill: String = (0..history).map(|i| format!("{i}\r\n")).collect();
        feed(&mut t, &fill);
        t.0.scroll_display(Scroll::Top);
        t.1.scroll_display(Scroll::Top);
        let before = store(&t.1).stats();
        let rows = 2 * history;
        for i in 0..rows {
            let row = if long {
                format!("{i:x<columns$}")
            } else {
                format!("{i} ordinary log entry\r\n")
            };
            feed(&mut t, &row);
        }
        let s = store(&t.1).stats();
        let (decoded, parsed, sealed, window) = (
            s.blocks_decoded - before.blocks_decoded,
            s.layouts_parsed - before.layouts_parsed,
            s.blocks_sealed - before.blocks_sealed,
            s.window_rows - before.window_rows,
        );
        let ctx = format!(
            "{what}: {rows} rows, {window} read by the view, {decoded} blocks decoded, \
             {parsed} layouts parsed, {sealed} blocks sealed"
        );
        assert_eq!(
            t.1.grid().display_offset(),
            t.1.grid().history_size(),
            "{ctx}"
        );
        assert!(window >= rows as u64 / 2, "{ctx}");
        eprintln!("{ctx}");
        assert!(sealed <= rows as u64 / 2 + 2, "{ctx}");
        if decoded > sealed + 2 || parsed > 2 * sealed + 2 {
            costly.push(ctx);
        }
        same(&t, what);
        store(&t.1).check_invariants();
    }
    assert!(
        costly.is_empty(),
        "blocks decoded or parsed again for each row: {costly:#?}"
    );
}

/// Read distinctive rows across block and line boundaries, then reflow the
/// same history and check the new row numbers against the ordinary grid.
#[test]
fn navigating_wrapped_cold_lines_after_reflow() {
    let mut t = terms(17, 5, 120, 4, TINY);
    for section in 0..3 {
        let text: String = (0..75).map(|i| format!(" {section}.{i}\u{754c}")).collect();
        feed(&mut t, &text);
        feed(&mut t, "\r\n");
    }
    assert!(store(&t.1).stats().blocks_sealed > 16);
    for width in [17, 11, 23] {
        t.0.resize(TermSize::new(width, 5));
        t.1.resize(TermSize::new(width, 5));
        for scroll in [
            Scroll::Top,
            Scroll::PageDown,
            Scroll::Delta(-19),
            Scroll::PageUp,
            Scroll::Bottom,
        ] {
            t.0.scroll_display(scroll);
            t.1.scroll_display(scroll);
            same(&t, &format!("width {width}, {scroll:?}"));
        }
    }
}

/// A head trim keeps a link whose last cell is the first one left, and
/// gives its charge back once that cell goes too. The history is long
/// enough that the trimmed line is read from its block, not from a copy the
/// view window made before the trim.
#[test]
fn a_head_trim_keeps_a_link_on_the_first_cell_left() {
    let mut t = terms(4, 2, 40, 1, Caps::PRODUCT);
    // Rows "abcd", "Lefg", "hijk"; the link is on "L" alone.
    feed(
        &mut t,
        "abcd\x1b]8;id=x;https://example.com/x\x1b\\L\x1b]8;;\x1b\\efghijk\r\n",
    );
    for i in 0..44 {
        feed(&mut t, &format!("{i}\r\n"));
        same(&t, &format!("line {i}"));
    }
    assert!(t.1.primary_grid().cold_stats().head_trims >= 1);
    assert_eq!(t.1.hyperlink_budget().used(), 0);
}

#[test]
fn a_taller_screen_promotes_cold_rows() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..30).map(|i| format!("row {i}\r\n")).collect();
    feed(&mut t, &text);
    let before = t.1.primary_grid().cold_stats().records_promoted;
    t.0.resize(TermSize::new(10, 9));
    t.1.resize(TermSize::new(10, 9));
    same(&t, "taller");
    assert!(t.1.primary_grid().cold_stats().records_promoted > before);
    // A limited pull promotes only what the ring needs.
    t.0.resize_pulling_history(TermSize::new(10, 14), 2);
    t.1.resize_pulling_history(TermSize::new(10, 14), 2);
    same(&t, "pull");
}

#[test]
fn a_column_change_rewraps_cold_lines_as_the_grid() {
    for (from, to) in [(12, 5), (5, 12), (9, 4), (4, 30)] {
        let mut t = terms(from, 3, 1000, 2, TINY);
        feed(&mut t, "short\r\n");
        feed(&mut t, &"wrapping line of text ".repeat(3));
        feed(
            &mut t,
            "\r\n\u{754c}a\u{754c}b\u{754c}c\u{754c}d\u{754c}\r\npad     \r\n",
        );
        feed(&mut t, "eeeeeeeeeeeeeeee\x1b[2K\r\n");
        feed(&mut t, &"\r\n".repeat(8));
        // View in cold history, so the rewrap moves it.
        t.0.scroll_display(Scroll::Delta(9));
        t.1.scroll_display(Scroll::Delta(9));
        same(&t, "before");
        t.0.resize(TermSize::new(to, 3));
        t.1.resize(TermSize::new(to, 3));
        same(&t, &format!("{from} to {to}"));
        assert!(t.1.primary_grid().cold_stats().reflows >= 1);
    }
}

#[test]
fn clears_and_reset_drop_the_store() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..30).map(|i| format!("row {i}\r\n")).collect();
    feed(&mut t, &text);
    assert!(!store(&t.1).is_empty());
    feed(&mut t, "\x1b[3J");
    same(&t, "CSI 3J");
    assert!(
        t.1.primary_grid().cold_store().is_none(),
        "the store goes with its rows"
    );
    feed(&mut t, &text);
    feed(&mut t, "\x1bc");
    same(&t, "RIS");
    assert!(t.1.primary_grid().cold_store().is_none());
}

#[test]
fn the_store_moves_with_the_primary_screen() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..30).map(|i| format!("row {i}\r\n")).collect();
    feed(&mut t, &text);
    let rows = store(&t.1).rows();
    feed(&mut t, "\x1b[?1049halt screen\r\n\r\n\r\n\r\n");
    same(&t, "alternate");
    assert_eq!(store(&t.1).rows(), rows);
    assert!(
        t.1.grid().cold_store().is_none(),
        "the alternate screen keeps no store"
    );
    t.0.resize(TermSize::new(7, 4));
    t.1.resize(TermSize::new(7, 4));
    same(&t, "alternate resized");
    feed(&mut t, "\x1b[?1049l");
    same(&t, "back");
}

#[test]
fn readers_answer_cold_rows_without_the_arena() {
    let mut t = terms(6, 2, 1000, 1, TINY);
    feed(
        &mut t,
        &"wide \u{754c}\u{754c}\u{754c} and wrapped text\r\n".repeat(20),
    );
    let (oracle, model) = (t.0.grid(), t.1.grid());
    let before = model.cold_fallback_reads();
    for line in (oracle.topmost_line().0..0).map(Line) {
        assert_eq!(oracle.row_end(line), model.row_end(line));
        assert_eq!(oracle.row_occupied(line), model.row_occupied(line));
        assert_eq!(oracle.row_is_clear(line), model.row_is_clear(line));
        model.with_row(line, |row| assert_same_row(&oracle[line], row, "with_row"));
    }
    let _ = model.visit_rows_rev(.., |line, row| {
        assert_same_row(&oracle[line], row, "visit_rows_rev");
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(
        model.cold_fallback_reads(),
        before,
        "a reader used the arena"
    );
    // Indexing a cold row outside the view does, and counts.
    let _ = &model[model.topmost_line()];
    assert_eq!(model.cold_fallback_reads(), before + 1);
}

#[test]
fn link_charges_follow_eviction_and_promotion() {
    let mut t = terms(8, 2, 6, 1, TINY);
    for i in 0..10 {
        feed(
            &mut t,
            &format!("\x1b]8;id=k{i};https://example.com/{i}\x1b\\link{i}\x1b]8;;\x1b\\\r\n"),
        );
        same(&t, &format!("link {i}"));
    }
    assert!(t.1.primary_grid().cold_stats().links_dropped >= 3);
    assert_eq!(t.0.hyperlink_budget().used(), t.1.hyperlink_budget().used());
    t.0.resize(TermSize::new(8, 6));
    t.1.resize(TermSize::new(8, 6));
    same(&t, "promoted");
    t.0.resize(TermSize::new(5, 6));
    t.1.resize(TermSize::new(5, 6));
    same(&t, "rewrapped");
}

#[test]
fn partial_wraps_clear_on_cold_rows() {
    let mut t = terms(12, 3, 1000, 1, TINY);
    feed(
        &mut t,
        "\x1b[?69h\x1b[2;6s\x1b[1;2Hpartial wrap inside\r\n\x1b[?69l",
    );
    feed(&mut t, &"\r\n".repeat(8));
    same(&t, "partial wraps");
    t.0.resize(TermSize::new(12, 4));
    t.1.resize(TermSize::new(12, 4));
    same(&t, "cleared");
    assert!(t.1.primary_grid().cold_stats().epochs >= 1);
}

#[test]
fn a_clone_shares_sealed_blocks_and_reads_the_same() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..30).map(|i| format!("row {i} \u{754c}\r\n")).collect();
    feed(&mut t, &text);
    let copy = t.1.grid().clone();
    compare_grids(t.0.grid(), &copy, "clone", true);
    assert_eq!(
        copy.cold_store().unwrap().sealed_blocks(),
        store(&t.1).sealed_blocks()
    );
}

#[cfg(feature = "serde")]
#[test]
fn a_cold_grid_serializes_as_the_grid_without_a_store() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..30).map(|i| format!("row {i}\r\n")).collect();
    feed(&mut t, &text);
    let mut oracle = t.0.grid().clone();
    oracle.truncate();
    let model = t.1.grid();
    let read: Grid<Cell> = serde_json::from_str(&serde_json::to_string(model).unwrap()).unwrap();
    assert!(read.cold_store().is_none());
    // Cursors and the view are not serialized; rows and sizes are.
    assert_eq!(oracle.history_size(), read.history_size());
    for line in (oracle.topmost_line().0..oracle.screen_lines() as i32).map(Line) {
        assert_same_row(&oracle[line], &read[line], &format!("read back {}", line.0));
    }
}

/// Indexing cold rows outside the view builds them into an arena that holds
/// at most the screen and 32 rows until the next change; the read past
/// that gets a blank row, counts, and fails a debug assertion.
#[test]
fn the_arena_holds_the_screen_and_32_rows() {
    let mut t = terms(10, 3, 1000, 2, TINY);
    let text: String = (0..80).map(|i| format!("row {i}\r\n")).collect();
    feed(&mut t, &text);
    let grid = t.1.grid();
    let top = grid.topmost_line().0;
    for line in top..top + 35 {
        assert_same_row(&t.0.grid()[Line(line)], &grid[Line(line)], "arena");
    }
    assert_eq!(grid.cold_fallback_reads(), 35);
    let past = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        grid[Line(top + 35)][Column(0)].c
    }));
    if cfg!(debug_assertions) {
        assert!(past.is_err(), "the read past the bound asserts");
    } else {
        assert_eq!(past.unwrap(), ' ', "the read past the bound is blank");
    }
    assert_eq!(grid.cold_fallback_reads(), 36);
    // The next change clears it.
    t.1.scroll_display(Scroll::Delta(1));
    assert_same_row(&t.0.grid()[Line(top)], &t.1.grid()[Line(top)], "after");
}

// ------------------------------------------------- promotion by rows

/// A completed line twenty times the hot ring's length, then a pull of one
/// row: promotion moves at most one row plus the hot ring's bound, the line
/// stays partly cold, and every row reads back unchanged.
#[test]
fn a_pull_promotes_rows_of_a_long_line_not_the_line() {
    let hot = 4;
    // Product caps: the line is one record, which the pull cuts.
    let mut t = terms(10, 3, 10_000, hot, Caps::PRODUCT);
    feed(
        &mut t,
        "\x1b]8;id=a;https://example.com/a\x1b\\head\x1b]8;;\x1b\\",
    );
    feed(&mut t, &"long".repeat(10 * 20 * hot / 4));
    feed(
        &mut t,
        "\x1b]8;id=b;https://example.com/b\x1b\\tail\x1b]8;;\x1b\\\r\n",
    );
    feed(&mut t, "after\r\n");
    same(&t, "printed");
    let cold = store(&t.1).rows();
    assert!(cold >= 15 * hot as u64, "{cold} cold rows");
    t.0.resize(TermSize::new(10, 4));
    t.1.resize(TermSize::new(10, 4));
    same(&t, "pulled");
    let moved = cold - store(&t.1).rows();
    assert!(moved <= 1 + hot as u64, "{moved} rows promoted");
    assert!(t.1.primary_grid().cold_stats().rows_cut >= 1);
    // More output, and the cut line's rows go cold again.
    feed(&mut t, &"more\r\n".repeat(12));
    same(&t, "after the cut");
}

/// An open line (the cursor still on it) twenty times the hot ring's
/// length, cut by a pull, then more output on it: the cut record is encoded
/// again and the line goes on, rows, links and history as without the store.
#[test]
fn a_cut_open_line_grows_again() {
    let hot = 3;
    let mut t = terms(8, 2, 10_000, hot, TINY);
    feed(
        &mut t,
        "start\r\n\x1b]8;id=c;https://example.com/c\x1b\\linked\x1b]8;;\x1b\\",
    );
    feed(&mut t, &"x".repeat(8 * 20 * hot));
    same(&t, "open");
    assert!(store(&t.1).line_open());
    t.0.resize(TermSize::new(8, 3));
    t.1.resize(TermSize::new(8, 3));
    same(&t, "cut");
    for i in 0..6 {
        let piece = format!("\x1b]8;id=d{i};https://example.com/d{i}\x1b\\y{i}\x1b]8;;\x1b\\");
        feed(&mut t, &(piece + &"z".repeat(8 * hot)));
        same(&t, &format!("grown {i}"));
    }
    feed(&mut t, "\r\nend\r\n");
    same(&t, "ended");
    assert!(t.1.primary_grid().cold_stats().regrown_rows > 0);
    assert_eq!(t.0.grid().history_size(), t.1.grid().history_size());
}

// ------------------------------------------------------ read memory

/// A 300 x 100 view scrolled into cold rows whose every cell has 30
/// combining marks: the decoded-block cache stays within 2 MiB, the view
/// window holds the screen and 32 rows, and nothing reads the arena.
#[test]
fn read_memory_stays_within_its_bound() {
    let (columns, lines) = (300, 100);
    let mut t = terms(columns, lines, 10_000, 8, Caps::PRODUCT);
    let cell: String = std::iter::once('a')
        .chain(std::iter::repeat_n('\u{301}', 30))
        .collect();
    let row = cell.repeat(columns);
    for _ in 0..(2 * lines + 100) {
        feed(&mut t, &row);
    }
    let history = t.1.grid().history_size();
    let hot = t.1.grid().hot_history_rows();
    assert!(history > hot + lines + 40, "{history} rows of history");
    // The view wholly in cold rows, with 16 rows on each side.
    let offset = hot + lines + 20;
    t.0.scroll_display(Scroll::Delta(offset as i32));
    t.1.scroll_display(Scroll::Delta(offset as i32));
    let grid = t.1.grid();
    let store = grid.cold_store().unwrap();
    assert_eq!(store.window_rows(), lines + 32);
    assert!(store.cached_bytes() <= super::cold::store::CACHE_BYTES);
    let view = -(grid.display_offset() as i32);
    let before = grid.cold_fallback_reads();
    for line in view..view + lines as i32 {
        assert_same_row(&t.0.grid()[Line(line)], &grid[Line(line)], "view");
    }
    assert_eq!(
        grid.cold_fallback_reads(),
        before,
        "the view read the arena"
    );
    // A bulk read keeps nothing it decodes; single-row reads across every
    // block keep both the reported cache charge and actual retained heap
    // allocations within the cache and layout bounds.
    let cached = store.cached_bytes();
    let _ = grid.visit_rows(.., |_, _| ControlFlow::<()>::Continue(()));
    assert_eq!(store.cached_bytes(), cached, "a bulk read filled the cache");
    let copy = grid.clone();
    let copy_store = copy.cold_store().unwrap();
    let live_before = counting::live();
    for line in copy.topmost_line().0..0 {
        copy.with_row(Line(line), |_| ());
    }
    let retained = counting::live() - live_before;
    let cached = copy_store.cached_bytes();
    assert!(
        cached > 0 && cached <= super::cold::store::CACHE_BYTES,
        "{cached} bytes cached"
    );
    let max_retained = (super::cold::store::CACHE_BYTES + (1 << 20) + (256 << 10)) as isize;
    assert!(
        retained <= max_retained,
        "decoded cache retained {retained} heap bytes (limit {max_retained}, reported {cached})"
    );
}

// ---------------------------------------------------- history memory

/// Heap bytes this thread holds, counted by the test binary's allocator.
use super::cold::alloc_count as counting;

/// Panes of 1 to `H + 200` lines of history, `seq` output and 100-character
/// lines at 190 columns, measured line by line with and without the store:
/// the store's side never holds more than the other plus its fixed overhead
/// (at most 1 KiB).
#[test]
fn history_never_costs_more_than_without_the_store() {
    for long in [false, true] {
        let size = TermSize::new(190, 24);
        let config = Config::default();
        let start = counting::live();
        let mut oracle = with_cold_config(None, || Term::new(config.clone(), &size, VoidListener));
        let oracle_made = counting::live() - start;
        let start = counting::live();
        let mut model = Term::new(config.clone(), &size, VoidListener);
        let model_made = counting::live() - start;
        let (mut oracle_bytes, mut model_bytes) = (oracle_made, model_made);
        let hot = super::storage::hot_rows_for(24);
        let mut parser: ansi::Processor = ansi::Processor::new();
        let mut model_parser: ansi::Processor = ansi::Processor::new();
        let mut worst = isize::MIN;
        for i in 0..hot + 200 + 24 {
            let line = if long {
                let text = format!("{i:09} {}", "the quick brown fox jumps over ".repeat(3));
                format!("{}\r\n", &text[..100])
            } else {
                format!("{i}\r\n")
            };
            let before = counting::live();
            parser.advance(&mut oracle, line.as_bytes());
            oracle_bytes += counting::live() - before;
            let before = counting::live();
            model_parser.advance(&mut model, line.as_bytes());
            model_bytes += counting::live() - before;
            worst = worst.max(model_bytes - oracle_bytes);
            assert!(
                model_bytes <= oracle_bytes + 1024,
                "{} lines of history ({}): {model_bytes} bytes with the store, {oracle_bytes} \
                 without",
                oracle.grid().history_size(),
                if long { "100 characters" } else { "seq" },
            );
        }
        assert!(
            model
                .grid()
                .cold_store()
                .is_some_and(|store| store.rows() > 100)
        );
        // The store's fixed part, made with the first cold row.
        assert!(
            ColdStore::fixed_bytes() <= 1024,
            "{}",
            ColdStore::fixed_bytes()
        );
        eprintln!(
            "long {long}: worst excess {worst} bytes; fixed {}",
            ColdStore::fixed_bytes()
        );
    }
}

/// Rows compacted to a few cells, rows of only default cells, and rows that
/// wrap all leave the ring in the form they have and read back as the grid
/// holds them.
#[test]
fn compact_empty_and_wrapping_rows_round_trip() {
    let mut t = terms(12, 2, 1000, 1, TINY);
    feed(&mut t, "ab\r\n\r\n\r\n\x1b[44mc\x1b[K\x1b[0m\r\n");
    feed(&mut t, "wrapping over three rows of twelve\r\n\r\nx\r\n");
    feed(&mut t, &"\r\n".repeat(6));
    same(&t, "rows");
    let stats = t.1.primary_grid().cold_stats();
    assert!(stats.compact_rows >= 6, "{stats:?}");
}

/// A line cut by a pull, then a lower line cap that evicts every cold row,
/// the cut record's included, before the line grows again: the record goes
/// with its live rows only, and the line goes on.
#[test]
fn a_lower_cap_evicts_a_cut_line() {
    let hot = 2;
    let mut t = terms(10, 3, 10_000, hot, Caps::PRODUCT);
    feed(&mut t, &"cut".repeat(10 * 12));
    same(&t, "open");
    t.0.resize(TermSize::new(10, 4));
    t.1.resize(TermSize::new(10, 4));
    same(&t, "cut");
    assert!(t.1.primary_grid().cold_stats().rows_cut >= 1);
    let mut config = Config {
        scrolling_history: t.1.grid().hot_history_rows(),
        hyperlink_bytes: 0,
        ..Config::default()
    };
    t.0.set_options(config.clone());
    t.1.set_options(config.clone());
    same(&t, "evicted");
    assert!(
        t.1.primary_grid()
            .cold_store()
            .is_none_or(ColdStore::is_empty)
    );
    config.scrolling_history = 10_000;
    t.0.set_options(config.clone());
    t.1.set_options(config);
    feed(&mut t, &"more".repeat(30));
    feed(&mut t, "\r\nend\r\n");
    same(&t, "grown");
}

/// Rows of stray spacers store no text and merge into one cell-map entry,
/// so their blocks seal only at the codec's cell ceiling and decode to more
/// than the cache's bound: such a block is used for the read and not kept.
#[test]
fn a_block_past_the_cache_bound_is_used_and_not_kept() {
    let (width, rows) = (300, 1000);
    let config = ColdConfig {
        hot: Some(1),
        caps: Caps::PRODUCT,
    };
    let mut grid: Grid<Cell> = with_cold_config(Some(config), || Grid::new(1, width, 10_000));
    let mut row: Row<Cell> = Row::new(width);
    for column in 0..width {
        row[Column(column)]
            .flags
            .insert(crate::term::cell::Flags::WIDE_CHAR_SPACER);
    }
    for _ in 0..rows {
        grid[Line(0)] = row.clone();
        grid.scroll_up(&(Line(0)..Line(1)), 1);
    }
    let store = grid.cold_store().unwrap();
    assert!(store.rows() > 900);
    let top = grid.topmost_line();
    grid.with_row(top, |read| assert_same_row(&row, read, "spacer row"));
    assert_eq!(store.cached_bytes(), 0, "a block past the bound was kept");
}

/// Sequential single-row `visit_rows` calls across multiple sealed blocks
/// decode each block once (both forward and reverse) and stay within the
/// decoded-block cache bound.
#[test]
fn sequential_single_row_visits_decode_each_block_once() {
    let mut t = terms(120, 4, 10_000, 4, Caps::PRODUCT);
    let mut text = String::new();
    for i in 0..2_200 {
        text.push_str(&format!("{i:09} {}\r\n", "abcdefghij".repeat(9)));
    }
    feed(&mut t, &text);
    let (oracle, model) = (t.0.grid(), t.1.grid());
    let sealed = model.cold_store().unwrap().sealed_blocks();
    assert!(sealed >= 3, "expected multiple sealed blocks, got {sealed}");
    let top = model.topmost_line().0;
    let ring_top = model.ring_top_line().0;
    let open_block = usize::from(model.cold_store().unwrap().rows() > 0).min(1);
    let expected_max = (sealed + open_block) as u64;

    // Forward single-row scan on a fresh clone (empty decoded cache).
    let fwd = model.clone();
    let fwd_store = fwd.cold_store().unwrap();
    let before = fwd_store.stats().blocks_decoded;
    for line in top..ring_top {
        let mut seen = 0usize;
        let _ = fwd.visit_rows(Line(line)..=Line(line), |got, row| {
            assert_eq!(got, Line(line));
            assert_same_row(&oracle[got], row, "fwd single-row visit");
            seen += 1;
            ControlFlow::<()>::Continue(())
        });
        assert_eq!(seen, 1);
    }
    let decoded_fwd = fwd_store.stats().blocks_decoded - before;
    assert!(
        decoded_fwd >= sealed as u64 && decoded_fwd <= expected_max,
        "forward single-row scan decoded {decoded_fwd} blocks for {sealed} sealed"
    );
    let cached = fwd_store.cached_bytes();
    assert!(
        cached > 0 && cached <= super::cold::store::CACHE_BYTES,
        "forward cached {cached} bytes"
    );

    // Reverse single-row scan on a fresh clone (empty decoded cache).
    let rev = model.clone();
    let rev_store = rev.cold_store().unwrap();
    let before = rev_store.stats().blocks_decoded;
    for line in (top..ring_top).rev() {
        let mut seen = 0usize;
        let _ = rev.visit_rows(Line(line)..=Line(line), |got, row| {
            assert_eq!(got, Line(line));
            assert_same_row(&oracle[got], row, "rev single-row visit");
            seen += 1;
            ControlFlow::<()>::Continue(())
        });
        assert_eq!(seen, 1);
    }
    let decoded_rev = rev_store.stats().blocks_decoded - before;
    assert!(
        decoded_rev >= sealed as u64 && decoded_rev <= expected_max,
        "reverse single-row scan decoded {decoded_rev} blocks for {sealed} sealed"
    );
    let cached = rev_store.cached_bytes();
    assert!(
        cached > 0 && cached <= super::cold::store::CACHE_BYTES,
        "reverse cached {cached} bytes"
    );
}

/// Full bulk `visit_rows` and `visit_rows_rev` leave the decoded-block cache
/// unchanged, whether the cache starts empty, warm, or with a tail-cut newest
/// record.
#[test]
fn bulk_visit_leaves_the_decoded_cache_unchanged() {
    // Use product caps so the tail-cut newest block holds more rows than
    // `VIEW_MARGIN` and is not wholly covered by the view window.
    let mut t = terms(10, 3, 10_000, 4, Caps::PRODUCT);
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!("row {i:03}\r\n"));
    }
    // End with a long wrapped line and pull one row so the newest cold block
    // has a tail-cut record (`tail > 0`).
    text.push_str(&"q".repeat(10 * 40));
    text.push_str("\r\n");
    feed(&mut t, &text);
    t.0.resize(TermSize::new(10, 4));
    t.1.resize(TermSize::new(10, 4));
    assert!(t.1.primary_grid().cold_stats().rows_cut >= 1);

    let (oracle, model) = (t.0.grid(), t.1.grid());
    let empty = model.clone();
    assert_eq!(empty.cold_store().unwrap().cached_bytes(), 0);
    let _ = empty.visit_rows(.., |line, row| {
        assert_same_row(&oracle[line], row, "bulk fwd");
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(
        empty.cold_store().unwrap().cached_bytes(),
        0,
        "bulk forward visit filled an empty cache"
    );
    let _ = empty.visit_rows_rev(.., |line, row| {
        assert_same_row(&oracle[line], row, "bulk rev");
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(
        empty.cold_store().unwrap().cached_bytes(),
        0,
        "bulk reverse visit filled an empty cache"
    );

    // Warm the cache with one partial visit, then confirm a bulk visit does
    // not change `cached_bytes`.
    let top = empty.topmost_line();
    let _ = empty.visit_rows(top..=top, |_, _| ControlFlow::<()>::Continue(()));
    let warmed = empty.cold_store().unwrap().cached_bytes();
    assert!(warmed > 0);
    let _ = empty.visit_rows(.., |_, _| ControlFlow::<()>::Continue(()));
    assert_eq!(empty.cold_store().unwrap().cached_bytes(), warmed);
    let _ = empty.visit_rows_rev(.., |_, _| ControlFlow::<()>::Continue(()));
    assert_eq!(empty.cold_store().unwrap().cached_bytes(), warmed);
}

/// Visiting rows already held by the view window skips block decoding, both
/// when the whole visit sits in the window and when a wider visit crosses a
/// block whose rows are all in the window.
#[test]
fn visiting_window_rows_does_not_decode_blocks() {
    let caps = Caps {
        block_text: 4096,
        block_attr: 4096,
        block_layout: 4096,
        block_records: 8,
        seg_cells: 64,
        seg_text: 64,
    };
    let mut t = terms(12, 6, 10_000, 4, caps);
    let text: String = (0..120).map(|i| format!("line {i:04}\r\n")).collect();
    feed(&mut t, &text);
    // Scroll into cold history so the window (6 + 32 = 38 rows) covers several
    // complete 8-row sealed blocks, with cold blocks above and below it.
    t.0.scroll_display(Scroll::Delta(55));
    t.1.scroll_display(Scroll::Delta(55));
    let (oracle, model) = (t.0.grid(), t.1.grid());
    let view_top = -(model.display_offset() as i32);
    let view_bottom = view_top + model.screen_lines() as i32 - 1;
    assert!(view_bottom < model.ring_top_line().0);

    // Clone keeps `window` and starts with an empty decoded-block cache.
    let copy = model.clone();
    let store = copy.cold_store().unwrap();
    let before = store.stats().blocks_decoded;
    let _ = copy.visit_rows(Line(view_top)..=Line(view_bottom), |line, row| {
        assert_same_row(&oracle[line], row, "window fwd");
        ControlFlow::<()>::Continue(())
    });
    let _ = copy.visit_rows_rev(Line(view_top)..=Line(view_bottom), |line, row| {
        assert_same_row(&oracle[line], row, "window rev");
        ControlFlow::<()>::Continue(())
    });
    for line in view_top..=view_bottom {
        let _ = copy.visit_rows(Line(line)..=Line(line), |got, row| {
            assert_same_row(&oracle[got], row, "window 1-row");
            ControlFlow::<()>::Continue(())
        });
    }
    assert_eq!(
        store.stats().blocks_decoded,
        before,
        "visiting window rows decoded a block"
    );
    assert_eq!(store.cached_bytes(), 0);

    // A wider range that starts 1 row above the window and ends inside the
    // window spans an outside block plus at least two full 8-row blocks wholly
    // inside the window: only the partially-outside block should decode.
    let copy2 = model.clone();
    let store2 = copy2.cold_store().unwrap();
    let before = store2.stats().blocks_decoded;
    let window_top = view_top - super::cold::store::VIEW_MARGIN as i32;
    let outside_start = window_top - 1;
    let inside_end = view_bottom;
    let _ = copy2.visit_rows(Line(outside_start)..=Line(inside_end), |line, row| {
        assert_same_row(&oracle[line], row, "mixed range");
        ControlFlow::<()>::Continue(())
    });
    let decoded = store2.stats().blocks_decoded - before;
    assert_eq!(
        decoded, 1,
        "blocks wholly inside the window should not decode (decoded {decoded})"
    );
}

/// Reusing a scratch row across visits must drop its cells when a visit ends,
/// so OSC 8 hyperlink charges go back to zero as soon as their cold rows are
/// evicted.
#[test]
fn visit_scratch_releases_hyperlinks_between_calls() {
    let mut t = terms(16, 2, 12, 2, TINY);
    for i in 0..8 {
        feed(
            &mut t,
            &format!("\x1b]8;id=v{i};https://example.com/v{i}\x1b\\link{i}\x1b]8;;\x1b\\\r\n"),
        );
    }
    let top = t.1.grid().topmost_line();
    let _ =
        t.1.grid()
            .visit_rows(top..=top, |_, _| ControlFlow::<()>::Continue(()));
    // Push plain rows to evict every linked row.
    feed(&mut t, &"plain\r\n".repeat(20));
    assert_eq!(t.1.hyperlink_budget().used(), 0);
}

/// Resizing a cold-enabled grid past `MAX_WIDTH` promotes any cold rows and
/// disables cold storage, both when cold rows exist and before a store is
/// allocated, so rows keep the full requested width.
#[test]
fn resize_above_max_width_disables_cold_storage() {
    let wide = super::cold::codec::MAX_WIDTH + 1;
    let config = ColdConfig {
        hot: Some(2),
        caps: TINY,
    };

    // Case 1: cold rows already exist when crossing MAX_WIDTH.
    let mut oracle: Grid<Cell> = with_cold_config(None, || Grid::new(2, 4, 20));
    let mut model: Grid<Cell> = with_cold_config(Some(config), || Grid::new(2, 4, 20));
    for i in 0..8u8 {
        let ch = (b'a' + i) as char;
        oracle[Line(0)][Column(0)].c = ch;
        model[Line(0)][Column(0)].c = ch;
        oracle.scroll_up(&(Line(0)..Line(2)), 1);
        model.scroll_up(&(Line(0)..Line(2)), 1);
    }
    assert!(model.cold_store().is_some_and(|s| s.rows() > 0));
    oracle.resize(true, 2, wide);
    model.resize(true, 2, wide);
    assert!(model.cold_store().is_none());
    assert_eq!(model.columns(), wide);
    assert_eq!(model.history_size(), oracle.history_size());
    let _ = model.visit_rows(.., |line, row| {
        assert_eq!(row.len(), wide);
        assert_eq!(row[Column(0)].c, oracle[line][Column(0)].c);
        assert_eq!(row[Column(wide - 1)], oracle[line][Column(wide - 1)]);
        ControlFlow::<()>::Continue(())
    });

    // Case 2: cold enabled with no store allocated yet when crossing MAX_WIDTH.
    let mut fresh: Grid<Cell> = with_cold_config(Some(config), || Grid::new(2, 4, 20));
    assert!(fresh.cold_store().is_none());
    fresh.resize(true, 2, wide);
    for i in 0..8u8 {
        fresh[Line(0)][Column(0)].c = (b'0' + i) as char;
        fresh.scroll_up(&(Line(0)..Line(2)), 1);
    }
    assert!(fresh.cold_store().is_none());
    assert_eq!(fresh.history_size(), 8);
    let _ = fresh.visit_rows(.., |_, row| {
        assert_eq!(row.len(), wide);
        ControlFlow::<()>::Continue(())
    });
}

/// Comparing grids with cold history deeper than the indexing arena cap walks
/// every cold row without touching the arena or missing differences.
#[test]
fn grid_equality_compares_all_cold_history_without_arena() {
    let config = ColdConfig {
        hot: Some(2),
        caps: TINY,
    };
    let build = |first_char: char| -> Grid<Cell> {
        let mut grid: Grid<Cell> = with_cold_config(Some(config), || Grid::new(4, 8, 500));
        for i in 0..120usize {
            let ch = if i == 0 {
                first_char
            } else {
                (b'a' + (i % 26) as u8) as char
            };
            grid[Line(0)][Column(0)].c = ch;
            grid.scroll_up(&(Line(0)..Line(4)), 1);
        }
        grid
    };

    let a = build('A');
    let a_clone = a.clone();
    let b = build('Z');
    assert!(a.cold_store().unwrap().rows() > 100);
    assert_eq!(a, a_clone);
    assert_ne!(a, b);
    assert_eq!(a.cold_fallback_reads(), 0);
    assert_eq!(a_clone.cold_fallback_reads(), 0);
    assert_eq!(b.cold_fallback_reads(), 0);
}

/// When the same `Hyperlink` allocation appears in both the head and tail of
/// one record, trimming both ends in either order rechecks surviving cells and
/// releases the OSC 8 budget charge once no surviving row holds the link.
#[test]
fn double_trimmed_record_releases_removed_hyperlink_budget() {
    use crate::term::cell::{Flags, HyperlinkBudget};

    for tail_first in [true, false] {
        let budget = HyperlinkBudget::new(4096);
        let link = budget.admit(
            Some("shared".to_string()),
            "https://example.com/shared".to_string(),
        );
        assert!(!link.is_refused());
        let charge = budget.used();
        assert!(charge > 0);

        let mut store = ColdStore::new(8, Caps::PRODUCT);
        let make_row = |ch: char, with_link: bool, wrap: bool| {
            let mut row: Row<Cell> = Row::new(8);
            row[Column(0)].c = ch;
            if with_link {
                row[Column(0)].set_hyperlink(Some(link.clone()));
            }
            if wrap {
                row[Column(7)].flags.insert(Flags::WRAPLINE);
            }
            row
        };
        let rows = [
            make_row('0', true, true),
            make_row('1', false, true),
            make_row('2', false, true),
            make_row('3', true, false),
        ];
        for row in &rows {
            store.push_row(&row[..], 8);
        }
        drop(rows);
        drop(link);
        assert_eq!(budget.used(), charge);

        if tail_first {
            let promoted = store.pop_back_rows(1);
            assert_eq!(promoted.len(), 1);
            drop(promoted);
            assert_eq!(budget.used(), charge);
            assert_eq!(store.evict_front(1), 1);
        } else {
            assert_eq!(store.evict_front(1), 1);
            assert_eq!(budget.used(), charge);
            let promoted = store.pop_back_rows(1);
            assert_eq!(promoted.len(), 1);
            drop(promoted);
        }
        assert_eq!(
            budget.used(),
            0,
            "hyperlink charge leaked after trimming both ends (tail_first={tail_first})"
        );
        assert_eq!(store.rows(), 2);
    }

    // Control: when a surviving middle row also holds the link, the charge
    // stays live until that row is evicted too.
    let budget = HyperlinkBudget::new(4096);
    let link = budget.admit(
        Some("mid".to_string()),
        "https://example.com/mid".to_string(),
    );
    let charge = budget.used();
    let mut store = ColdStore::new(8, Caps::PRODUCT);
    for (idx, with_link, wrap) in [
        (0, true, true),
        (1, true, true),
        (2, false, true),
        (3, true, false),
    ] {
        let mut row: Row<Cell> = Row::new(8);
        row[Column(0)].c = (b'0' + idx) as char;
        if with_link {
            row[Column(0)].set_hyperlink(Some(link.clone()));
        }
        if wrap {
            row[Column(7)].flags.insert(Flags::WRAPLINE);
        }
        store.push_row(&row[..], 8);
    }
    drop(link);
    let promoted = store.pop_back_rows(1);
    drop(promoted);
    assert_eq!(store.evict_front(1), 1);
    assert_eq!(budget.used(), charge);
    assert!(store.row(store.base())[Column(0)].hyperlink().is_some());
    assert_eq!(store.evict_front(1), 1);
    assert_eq!(budget.used(), 0);
}

/// `Decoded::retained_bytes` counts shared `Arc<CellExtra>` allocations once
/// and charges unique combining-mark extras and buffers per cell.
#[test]
fn decoded_retained_bytes_counts_shared_extras_once() {
    use super::cold::codec::{BlockBuilder, decode_block};
    use crate::vte::ansi::{Color, NamedColor};

    let width = 100;
    let rows = 5;

    // Shared underline color across all 500 cells: one shared Arc<CellExtra>.
    let mut b_shared = BlockBuilder::new(width);
    let mut shared_row: Row<Cell> = Row::new(width);
    for col in 0..width {
        shared_row[Column(col)].c = 'x';
        shared_row[Column(col)].set_underline_color(Some(Color::Named(NamedColor::Red)));
    }
    for _ in 0..rows {
        b_shared.begin_line();
        b_shared.begin_record();
        b_shared.push_cells(&shared_row[..], width, false);
        b_shared.end_record(false, 0);
    }
    let decoded_shared = decode_block(&b_shared.seal()).unwrap();
    let shared_bytes = decoded_shared.retained_bytes();
    let base_bytes = decoded_shared.cells.capacity() * std::mem::size_of::<Cell>()
        + decoded_shared.layout.recs.capacity()
            * std::mem::size_of::<super::cold::codec::RecMeta>()
        + decoded_shared.layout.map.capacity() * std::mem::size_of::<(u8, u32)>();
    // One shared Arc<CellExtra> adds ~100 bytes, nowhere near 500 copies.
    assert!(
        shared_bytes > base_bytes && shared_bytes < base_bytes + 512,
        "shared extra overcounted: retained={shared_bytes}, base={base_bytes}"
    );

    // Unique 30-combining-mark buffers on every cell: charged once per cell.
    let mut b_marks = BlockBuilder::new(width);
    let mut marks_row: Row<Cell> = Row::new(width);
    for col in 0..width {
        marks_row[Column(col)].c = 'a';
        for _ in 0..30 {
            marks_row[Column(col)].push_zerowidth('\u{301}');
        }
    }
    for _ in 0..rows {
        b_marks.begin_line();
        b_marks.begin_record();
        b_marks.push_cells(&marks_row[..], width, false);
        b_marks.end_record(false, 0);
    }
    let decoded_marks = decode_block(&b_marks.seal()).unwrap();
    let marks_bytes = decoded_marks.retained_bytes();
    let per_cell_min =
        30 * std::mem::size_of::<char>() + std::mem::size_of::<crate::term::cell::CellExtra>();
    assert!(
        marks_bytes >= base_bytes + width * rows * per_cell_min,
        "combining-mark extras undercounted: retained={marks_bytes}, base={base_bytes}"
    );
}

/// Regrowing a cut multi-record line must continue the existing logical line
/// across its earlier segments instead of starting a new line at the cut.
#[test]
fn regrowing_a_multi_record_cut_line_continues_the_existing_line() {
    let mut t = terms(10, 4, 200, 2, TINY);
    // Write a single long open line spanning several blocks under `TINY` caps,
    // including wide characters and hyperlinks across segment boundaries.
    for i in 0..16 {
        feed(
            &mut t,
            &format!("\x1b]8;id=r{i};https://example.test/r{i}\x1b\\ab\u{754c}cd\x1b]8;;\x1b\\"),
        );
    }
    assert!(
        t.1.grid().cold_store().unwrap().sealed_blocks() >= 3,
        "line should span multiple sealed blocks"
    );

    // Cut the open line by pulling 1 row into a taller screen, then append
    // more output to the same line so the cut record regrows into the open
    // block while earlier segments remain sealed.
    t.0.resize(TermSize::new(10, 5));
    t.1.resize(TermSize::new(10, 5));
    compare_grids(t.0.grid(), t.1.grid(), "after cut", true);

    for i in 0..8 {
        feed(&mut t, &format!("z{i}\u{754c}q"));
    }
    feed(&mut t, "\r\nnext\r\n");
    compare_grids(t.0.grid(), t.1.grid(), "after regrow", true);
    t.1.grid().cold_store().unwrap().check_invariants();

    // Narrow and widen across the seam: if regrow had broken the line into a
    // new line at the cut, column reflow would not join cells across the seam.
    for &(cols, lines) in &[(7, 5), (15, 5), (6, 5), (12, 5)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("after resize {cols}x{lines}"),
            true,
        );
        t.1.grid().cold_store().unwrap().check_invariants();
    }
}

/// Serde serialization after lazy column reflow produces the exact same JSON
/// as a grid without a cold store, across regular, padded, irregular and cut
/// open lines, without decoding ordinary cold lines during reflow.
#[cfg(feature = "serde")]
#[test]
fn a_lazily_reflowed_cold_grid_serializes_as_the_grid_without_a_store() {
    let mut t = terms(12, 4, 200, 2, TINY);
    // Padded line, wide line, irregular DCH line, erased continuation row, and
    // an open line spanning multiple blocks.
    feed(&mut t, &"padded   ".repeat(3));
    feed(&mut t, "\r\n");
    feed(&mut t, &"\u{754c}x".repeat(12));
    feed(&mut t, "\r\n");
    feed(&mut t, &"wrap".repeat(7));
    feed(&mut t, "\x1b[1A\x1b[2P\x1b[1B\r\n");
    feed(&mut t, &"erased".repeat(4));
    feed(&mut t, "\x1b[2K\r\n");
    for i in 0..10 {
        feed(&mut t, &format!("line{i:02}----\r\n"));
    }
    feed(&mut t, &"open\u{754c}".repeat(12));

    for &(cols, lines) in &[(7, 4), (17, 4), (9, 5), (14, 4)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("resize {cols}x{lines}"),
            true,
        );
    }
    let stats = t.1.grid().cold_stats();
    assert!(stats.reflows >= 4, "{stats:?}");
    assert_eq!(
        stats.reflow_ordinary,
        super::cold::store::DecodeCounts::default(),
        "ordinary cold lines must not decode during reflow"
    );

    let model_json = serde_json::to_string(t.1.grid()).expect("serialize model");
    let restored: Grid<Cell> = serde_json::from_str(&model_json).expect("deserialize");
    assert!(restored.cold_store().is_none());
    let mut oracle = t.0.grid().clone();
    oracle.truncate();
    assert_eq!(oracle.history_size(), restored.history_size());
    assert_eq!(oracle.screen_lines(), restored.screen_lines());
    assert_eq!(oracle.columns(), restored.columns());
    for line in (oracle.topmost_line().0..oracle.screen_lines() as i32).map(Line) {
        assert_same_row(&oracle[line], &restored[line], &format!("serde {line:?}"));
    }
}

/// The cold store's fixed per-pane footprint stays within 1 KiB.
#[test]
fn fixed_store_footprint_stays_within_one_kib() {
    assert!(
        ColdStore::fixed_bytes() <= 1024,
        "ColdStore::fixed_bytes() = {} > 1024",
        ColdStore::fixed_bytes()
    );
}

/// Streaming a single open line well past the scrollback line cap head-trims
/// the oldest sealed prefix block in place without sealing the open block on
/// every row, keeping sealed blocks full and matching the oracle through
/// subsequent resizes.
#[test]
fn streaming_single_open_line_past_cap_keeps_full_blocks() {
    let mut t = terms(40, 4, 200, 4, Caps::PRODUCT);
    // Stream 1,200 wrapped rows (48 KiB, 6x the line cap) on a single open
    // line with mixed ASCII, wide chars, and periodic hyperlinks.
    let mut chunk = String::new();
    for i in 0..1_200usize {
        chunk.clear();
        if i % 100 == 0 {
            chunk.push_str(&format!(
                "\x1b]8;id=s{i};https://example.test/s{i}\x1b\\{i:04}\u{754c}abcdef\x1b]8;;\x1b\\"
            ));
            chunk.push_str(&"x".repeat(28));
        } else {
            chunk.push_str(&format!("{i:04}"));
            chunk.push_str(&"a".repeat(36));
        }
        feed(&mut t, &chunk);
    }
    compare_grids(t.0.grid(), t.1.grid(), "after streaming open line", true);
    let store = t.1.grid().cold_store().unwrap();
    store.check_invariants();
    // Without in-place prefix trimming, each eviction after row 200 would seal
    // a 1-row block (> 900 seals). Full blocks stay under a handful of seals.
    assert!(
        store.sealed_blocks() <= 4,
        "expected full blocks, got {} sealed blocks",
        store.sealed_blocks()
    );
    assert!(
        store.stats().blocks_sealed <= 12,
        "evictions sealed the open block too often: {:?}",
        store.stats()
    );
    assert_eq!(t.0.hyperlink_budget().used(), t.1.hyperlink_budget().used());

    // Resize both narrower and wider across the head-trimmed open line.
    for &(cols, lines) in &[(25, 4), (63, 6), (19, 4)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("after resize {cols}x{lines}"),
            true,
        );
        t.1.grid().cold_store().unwrap().check_invariants();
    }
}

/// A head-trimmed, tail-cut regular open line at its written width splits
/// cleanly instead of regrowing into an irregular open line when an irregular
/// row arrives, preserving `State::h` reflow coordinates across reads,
/// evictions, and subsequent column reflows.
#[test]
fn head_trimmed_cut_regular_open_line_splits_on_irregular_row() {
    use super::cold::reference::reflow_ref;
    use crate::term::cell::Flags;

    let width = 5;
    let caps = Caps {
        block_text: 4096,
        block_attr: 4096,
        block_layout: 4096,
        block_records: 2,
        seg_cells: 10,
        seg_text: 64,
    };
    let mut store = ColdStore::new(width, caps);
    let mut oracle: Vec<Row<Cell>> = Vec::new();

    // Row 0: 4 narrow cells + printed leading spacer before a wide char on row 1.
    let mut r0: Row<Cell> = Row::new(width);
    for (col, ch) in ['a', 'b', 'c', 'd'].into_iter().enumerate() {
        r0[Column(col)].c = ch;
    }
    r0[Column(4)]
        .flags
        .insert(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE);

    // Row 1: wide char + spacer + 3 narrow cells, wrapping into block 1.
    let mut r1: Row<Cell> = Row::new(width);
    r1[Column(0)].c = '\u{754c}';
    r1[Column(0)].flags.insert(Flags::WIDE_CHAR);
    r1[Column(1)].c = ' ';
    r1[Column(1)].flags.insert(Flags::WIDE_CHAR_SPACER);
    r1[Column(2)].c = 'e';
    r1[Column(3)].c = 'f';
    r1[Column(4)].c = 'g';
    r1[Column(4)].flags.insert(Flags::WRAPLINE);

    // Row 2 & Row 3: two more regular wrapping rows in block 1.
    let mut r2: Row<Cell> = Row::new(width);
    for (col, ch) in ['h', 'i', 'j', 'k', 'l'].into_iter().enumerate() {
        r2[Column(col)].c = ch;
    }
    r2[Column(4)].flags.insert(Flags::WRAPLINE);

    let mut r3: Row<Cell> = Row::new(width);
    for (col, ch) in ['m', 'n', 'o', 'p', 'q'].into_iter().enumerate() {
        r3[Column(col)].c = ch;
    }
    r3[Column(4)].flags.insert(Flags::WRAPLINE);

    for r in [&r0, &r1] {
        store.push_row(&r[..], width);
        oracle.push(r.clone());
    }
    store.seal();
    for r in [&r2, &r3] {
        store.push_row(&r[..], width);
        oracle.push(r.clone());
    }
    store.seal();
    assert_eq!(store.sealed_blocks(), 2);

    // Head-trim row 0 (`st.h = 4` in reflow coordinates, 5 written cells).
    assert_eq!(store.evict_front(1), 1);
    oracle.remove(0);

    // Tail-cut row 3 (`has_cut = true`, `open = None`).
    let popped = store.pop_back_rows(1);
    assert_eq!(popped.len(), 1);
    assert_same_row(&oracle.pop().unwrap(), &popped[0], "popped tail");

    // Push an irregular row (interior `WRAPLINE` at col 1, closed line).
    let mut irreg: Row<Cell> = Row::new(width);
    irreg[Column(0)].c = 'X';
    irreg[Column(1)].c = 'Y';
    irreg[Column(1)].flags.insert(Flags::WRAPLINE);
    irreg[Column(2)].c = 'Z';
    store.push_row(&irreg[..], 3);
    oracle.push(irreg);

    store.check_invariants();
    assert_eq!(store.rows(), oracle.len() as u64);
    for (i, expected) in oracle.iter().enumerate() {
        let id = store.base() + i as u64;
        assert_same_row(expected, &store.row(id), &format!("row {i} after split"));
    }

    // Reflow both narrower and wider and check against the reference loop.
    let (oracle_narrow, _) = reflow_ref(oracle.clone(), width, 3);
    let mut store_narrow = store.clone();
    store_narrow.reflow_anchors(3, [store_narrow.base(); 4]);
    store_narrow.check_invariants();
    assert_eq!(store_narrow.rows(), oracle_narrow.len() as u64);
    for (i, expected) in oracle_narrow.iter().enumerate() {
        assert_same_row(
            expected,
            &store_narrow.row(store_narrow.base() + i as u64),
            &format!("narrow row {i}"),
        );
    }

    let (oracle_wide, _) = reflow_ref(oracle, width, 8);
    let mut store_wide = store.clone();
    store_wide.reflow_anchors(8, [store_wide.base(); 4]);
    store_wide.check_invariants();
    assert_eq!(store_wide.rows(), oracle_wide.len() as u64);
    for (i, expected) in oracle_wide.iter().enumerate() {
        assert_same_row(
            expected,
            &store_wide.row(store_wide.base() + i as u64),
            &format!("wide row {i}"),
        );
    }
}

/// Head-trimming an interior `split_open` line whose surviving last row ends
/// with a linked `LEADING_WIDE_CHAR_SPACER` keeps both the hyperlink and its
/// OSC 8 budget charge even when the store's newest line does not end with a
/// leading spacer.
#[test]
fn head_trim_split_open_line_keeps_trailing_leading_spacer_hyperlink() {
    use crate::term::cell::{Flags, HyperlinkBudget};

    let width = 5;
    let budget = HyperlinkBudget::new(4096);
    let link = budget.admit(
        Some("lead".to_string()),
        "https://example.test/lead-spacer".to_string(),
    );
    assert!(!link.is_refused());
    let charge = budget.used();
    assert!(charge > 0);

    let mut store = ColdStore::new(width, Caps::PRODUCT);

    let make_plain_wrap = |start: u8| {
        let mut row: Row<Cell> = Row::new(width);
        for col in 0..width {
            row[Column(col)].c = (start + col as u8) as char;
        }
        row[Column(width - 1)].flags.insert(Flags::WRAPLINE);
        row
    };
    let r0 = make_plain_wrap(b'0');
    let r1 = make_plain_wrap(b'a');

    // Row 2 ends with a `LEADING_WIDE_CHAR_SPACER` carrying the sole reference
    // to `link`.
    let mut r2: Row<Cell> = Row::new(width);
    for (col, ch) in ['p', 'q', 'r', 's'].into_iter().enumerate() {
        r2[Column(col)].c = ch;
    }
    r2[Column(4)]
        .flags
        .insert(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE);
    r2[Column(4)].set_hyperlink(Some(link.clone()));

    store.push_row(&r0[..], width);
    store.push_row(&r1[..], width);
    store.push_row(&r2[..], width);
    store.seal();
    drop(r2);
    drop(link);
    assert_eq!(budget.used(), charge);

    // Head-trim row 0 (`st.h = width`, `open_ends_lead = true`).
    assert_eq!(store.evict_front(1), 1);
    assert_eq!(budget.used(), charge);

    // Push a non-wrapping narrow row whose col 0 is not `WIDE_CHAR`, splitting
    // the head-trimmed prefix (`split_open = true`, `keep_lead = true`, and
    // clearing `store.open_ends_lead` to `false`).
    let mut r3: Row<Cell> = Row::new(width);
    r3[Column(0)].c = 'x';
    r3[Column(1)].c = 'y';
    store.push_row(&r3[..], 2);
    store.check_invariants();
    assert_eq!(budget.used(), charge);

    // Head-trim row 1 from the interior `split_open` line: row 2 stays live, so
    // its trailing leading-spacer link and budget charge must stay intact.
    assert_eq!(store.evict_front(1), 1);
    store.check_invariants();
    assert_eq!(
        budget.used(),
        charge,
        "trailing leading-spacer link was pruned from a live split_open line"
    );
    let survived = store.row(store.base());
    assert!(
        survived[Column(4)]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER)
    );
    assert_eq!(
        survived[Column(4)].hyperlink().as_ref().map(|h| h.uri()),
        Some("https://example.test/lead-spacer")
    );
    drop(survived);

    // Evicting row 2 releases the link charge cleanly.
    assert_eq!(store.evict_front(1), 1);
    assert_eq!(budget.used(), 0);
}

/// Post-resize natural trivial records take the direct fast path across
/// `visit_rows`, `row_end`, and `row_occupied` without per-row allocations or
/// block decoding for metadata queries, while matching the oracle across
/// single-row, multi-row, empty, and tail-empty lines.
#[test]
fn post_resize_trivial_reads_use_fast_path_and_match_oracle() {
    use super::cold::alloc_count;

    let mut t = terms(80, 6, 10_000, 8, Caps::PRODUCT);
    let mut text = String::new();
    for i in 0..240usize {
        if i % 25 == 0 {
            text.push_str("\r\n");
        } else if i % 17 == 0 {
            // Wrapped multi-row ASCII line.
            text.push_str(&format!("wrap-{i:04}-"));
            text.push_str(&"x".repeat(120));
            text.push_str("\r\n");
        } else if i % 19 == 0 {
            // Line with erased trailing cells (`tail_empty > 0`).
            text.push_str(&format!("pad-{i:04}-"));
            text.push_str(&"y".repeat(90));
            text.push_str("\x1b[2K\r\n");
        } else {
            text.push_str(&format!(
                "line {i:04}: ordinary ascii log payload for post-resize reads\r\n"
            ));
        }
    }
    feed(&mut t, &text);

    for &(cols, lines) in &[(40, 6), (80, 6), (120, 6), (35, 6), (80, 6)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("post-resize trivial {cols}x{lines}"),
            true,
        );
        t.1.grid().cold_store().unwrap().check_invariants();
    }

    // After returning to 80 cols (`enc.written == false`), warm layout cache
    // on the oldest sealed block, then verify `row_end` and `row_occupied`
    // decode zero blocks and perform zero heap allocations across the block.
    let copy = t.1.grid().clone();
    let store = copy.cold_store().unwrap();
    let base = store.base();
    let probe_count = store.rows().min(160);
    assert!(probe_count >= 100);
    let _ = store.row_end(base);
    let dec_before = store.stats().blocks_decoded;
    let (_, allocs) = alloc_count::allocations(|| {
        for off in 0..probe_count {
            let id = base + off;
            let _ = store.row_end(id);
            let _ = store.row_occupied(id);
        }
    });
    assert_eq!(
        store.stats().blocks_decoded,
        dec_before,
        "trivial post-resize metadata queries must not decode blocks"
    );
    // Only the rare `tail_empty` records with stored states fall back to
    // `resolve_line`; ordinary natural trivial records allocate nothing.
    assert!(
        allocs < probe_count,
        "post-resize trivial metadata queries fell off the fast path ({allocs} allocs for {probe_count} rows)"
    );
}

/// Resizing a single continuing non-trivial line spanning many sealed blocks
/// matches the oracle, prunes dead links in place, and keeps peak transient
/// heap usage bounded by O(1) layouts rather than O(blocks) layouts.
#[test]
fn reflow_of_multi_block_continuing_line_is_exact_and_bounds_transient_memory() {
    use super::cold::alloc_count;

    // Small block caps so a single non-trivial continuing line spans >= 15 blocks.
    let caps = Caps {
        block_text: 256,
        block_attr: 256,
        block_layout: 1024,
        block_records: 2,
        seg_cells: 36,
        seg_text: 64,
    };
    let mut t = terms(12, 4, 5_000, 4, caps);
    for i in 0..360usize {
        if i % 15 == 0 {
            feed(
                &mut t,
                &format!("\x1b]8;id=m{i};https://example.test/m{i}\x1b\\a\u{754c}b\x1b]8;;\x1b\\"),
            );
        } else {
            feed(&mut t, "x\u{754c}y");
        }
    }
    let blocks = t.1.grid().cold_store().unwrap().sealed_blocks();
    assert!(
        blocks >= 15,
        "expected continuing line across >= 15 sealed blocks, got {blocks}"
    );

    // Narrow and widen while the line is still open (carry cuts interior blocks),
    // then close the line and resize again.
    for &(cols, lines) in &[(7, 4), (19, 4), (5, 4)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("open multi-block resize {cols}x{lines}"),
            true,
        );
        t.1.grid().cold_store().unwrap().check_invariants();
        assert_eq!(
            t.0.hyperlink_budget().used(),
            t.1.hyperlink_budget().used(),
            "hyperlink budget drift after open resize {cols}x{lines}"
        );
    }

    feed(&mut t, "tail\r\n");
    for &(cols, lines) in &[(13, 4), (6, 4), (17, 4)] {
        t.0.resize(TermSize::new(cols, lines));
        t.1.resize(TermSize::new(cols, lines));
        compare_grids(
            t.0.grid(),
            t.1.grid(),
            &format!("closed multi-block resize {cols}x{lines}"),
            true,
        );
        t.1.grid().cold_store().unwrap().check_invariants();
    }
    assert_eq!(
        t.1.grid().cold_stats().reflow_ordinary,
        super::cold::store::DecodeCounts::default()
    );

    // Memory check: build a single continuing non-trivial line spanning >= 30
    // layout-capped blocks using alternating 1-scalar and 2-scalar narrow cells
    // (large `Layout::map` per block, zero `Shape` runs) and confirm peak live
    // heap delta during `reflow` stays O(1) in block count rather than O(blocks).
    let big_caps = Caps {
        block_text: 64 * 1024,
        block_attr: 64 * 1024,
        block_layout: 16 * 1024,
        block_records: 8,
        seg_cells: 16 * 1024,
        seg_text: 32 * 1024,
    };
    let mut store = ColdStore::new(10, big_caps);
    let mut alt_row: Row<Cell> = Row::new(10);
    for c in 0..10 {
        alt_row[Column(c)].c = 'e';
        if c % 2 == 1 {
            alt_row[Column(c)].push_zerowidth('\u{301}');
        }
    }
    alt_row[Column(9)].flags.insert(Flags::WRAPLINE);
    for _ in 0..30_000 {
        store.push_row(&alt_row[..], 10);
    }
    let mut end_row: Row<Cell> = Row::new(10);
    end_row[Column(0)].c = '.';
    store.push_row(&end_row[..], 1);
    store.seal();
    let sealed = store.sealed_blocks();
    assert!(sealed >= 30, "expected >= 30 sealed blocks, got {sealed}");

    let (_, peak_delta) = alloc_count::peak_live_delta(|| {
        store.reflow_anchors(7, [store.base(); 4]);
    });
    store.check_invariants();
    // Each 16 KiB layout frame expands to ~64 KiB of `Layout::map` entries
    // (~2 MiB+ if all `sealed` layouts stayed live at once). With incremental
    // shape assembly, only one block's `Layout` is ever live at a time.
    assert!(
        peak_delta < 512 * 1024,
        "reflow retained O(blocks) layouts: peak_delta={peak_delta}, blocks={sealed}"
    );
}

/// Walking metadata queries (`row_end`, `row_occupied`) across a widened wide
/// line with a large `State::alive` borrows the stored state without cloning
/// `alive`, and `ColdStore::stored_bytes` accounts for `alive`'s heap storage.
#[test]
fn widened_wide_line_metadata_queries_do_not_clone_alive_and_stored_bytes_counts_alive() {
    use super::cold::alloc_count;

    let mut store = ColdStore::new(3, Caps::PRODUCT);
    // Build one continuous wide line of 600 rows at width 3: each row holds
    // one wide char (cols 0..1) and a `LEADING_WIDE_CHAR_SPACER` at col 2.
    let mut row: Row<Cell> = Row::new(3);
    row[Column(0)].c = '\u{754c}';
    row[Column(0)].flags.insert(Flags::WIDE_CHAR);
    row[Column(1)].c = ' ';
    row[Column(1)].flags.insert(Flags::WIDE_CHAR_SPACER);
    row[Column(2)]
        .flags
        .insert(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE);
    for _ in 0..600 {
        store.push_row(&row[..], 3);
    }
    let mut last: Row<Cell> = Row::new(3);
    last[Column(0)].c = '\u{754c}';
    last[Column(0)].flags.insert(Flags::WIDE_CHAR);
    last[Column(1)].c = ' ';
    last[Column(1)].flags.insert(Flags::WIDE_CHAR_SPACER);
    store.push_row(&last[..], 2);
    store.seal();

    let bytes_before_widen = store.stored_bytes();
    // Widen 3 -> 5: every second written leading spacer (~300 positions,
    // >= 2,400 bytes) stays alive in `State::alive`.
    store.reflow_anchors(5, [store.base(); 4]);
    store.check_invariants();
    let bytes_after_widen = store.stored_bytes();
    assert!(
        bytes_after_widen >= bytes_before_widen + 2_000,
        "stored_bytes did not account for State::alive: before={bytes_before_widen}, after={bytes_after_widen}"
    );

    let rows = store.rows();
    assert!(rows >= 250);
    // Warm the layout cache before measuring per-row allocations.
    let base = store.base();
    let _ = store.row_end(base);
    let (_, bytes_alloc) = alloc_count::allocated_bytes(|| {
        for off in 0..rows {
            let id = base + off;
            let end = store.row_end(id);
            let occ = store.row_occupied(id);
            if off + 1 < rows {
                assert!(end.wraps);
                assert_eq!(occ, Column(5));
            } else {
                assert!(!end.wraps);
            }
        }
    });
    // Cloning a >= 2,400-byte `State::alive` on every `row_end` and
    // `row_occupied` call across >= 250 rows would allocate > 1.2 MiB.
    assert!(
        bytes_alloc < 256 * 1024,
        "metadata walk cloned State::alive per row ({bytes_alloc} bytes across {rows} rows)"
    );

    // Narrowing drops all surviving leading spacers and shrinks `stored_bytes`.
    store.reflow_anchors(3, [store.base(); 4]);
    store.check_invariants();
    assert!(
        store.stored_bytes() + 2_000 <= bytes_after_widen,
        "stored_bytes did not drop after narrowing cleared State::alive"
    );
}

/// Streaming an endless open line past the history cap when every row seals a
/// new block (`block_text = 1`) must head-trim prefix segments and resume the
/// open line in O(1) without walking all sealed prefix blocks per row, and
/// must stay cell-for-cell identical to the ring oracle (links included).
#[test]
fn streaming_open_line_with_single_row_blocks_stays_exact_and_linear() {
    let caps = Caps {
        block_text: 1,
        block_attr: 256,
        block_layout: 24,
        block_records: 4,
        seg_cells: 32,
        seg_text: 16,
    };
    let mut t = terms(4, 3, 200, 2, caps);
    // Repeat a character 4,000 times (~1,000 rows at width 4) with a link prefix
    // so both prefix-block eviction and link pruning exercise the O(1) paths.
    feed(
        &mut t,
        "\x1b]8;id=s;https://example.com/s\x1b\\ab\x1b]8;;\x1b\\r\x1b[4000b",
    );
    let store = t.1.primary_grid().cold_store().expect("cold store");
    store.check_invariants();
    assert!(
        store.sealed_blocks() >= 190,
        "expected ~198 single-row sealed prefix blocks, got {}",
        store.sealed_blocks()
    );
    same(&t, "streaming single-row blocks at cap");

    // Continue, close the line, and resize to verify state continuity.
    feed(&mut t, "tail\r\nnext\r\n");
    t.1.primary_grid()
        .cold_store()
        .expect("cold store")
        .check_invariants();
    same(&t, "closed after single-row block stream");

    t.0.resize(TermSize::new(9, 5));
    t.1.resize(TermSize::new(9, 5));
    t.1.primary_grid()
        .cold_store()
        .expect("cold store")
        .check_invariants();
    same(&t, "resized after single-row block stream");
}
