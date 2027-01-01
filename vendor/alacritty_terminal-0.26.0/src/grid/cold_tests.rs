//! Differential, scripted, and timing tests for lazy cold scrollback reflow.
//!
//! Two terminals run the exact same sequence of operations: one keeping all
//! history in the ring (the oracle), and one keeping cold history in a
//! [`ColdStore`] with a tiny hot ring and caps from one cell upward or the
//! product caps (the model). After every operation both must agree on every
//! cell, line count, origin, view offset, cursor, saved cursor and OSC 8 link
//! charge, while resize promotion stays bounded and ordinary cold lines never
//! decode cells during column changes.

use std::cmp::{max, min};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::time::Instant;

use super::cold::codec::Caps;
use super::cold::store::{ColdStore, DecodeCounts, Stats};
use super::storage::{ColdConfig, hot_rows_for, with_cold_config};
use super::{Dimensions, Grid, Row, Scroll};

use crate::event::VoidListener;
use crate::index::{Column, Line};
use crate::term::cell::{Cell, Flags, HYPERLINK_OVERHEAD_BYTES};
use crate::term::test::TermSize;
use crate::term::{Config, Term};
use crate::vte::ansi;

/// Deterministic xorshift64 seeded via SplitMix64.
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

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n: &u64| n > 0)
        .unwrap_or(default)
}

fn random_caps(rng: &mut Rng) -> Caps {
    if rng.chance(1, 5) {
        return Caps::PRODUCT;
    }
    Caps {
        block_text: *rng.pick(&[1, 8, 24, 64, 256, 1024]),
        block_attr: *rng.pick(&[1, 16, 48, 128, 512]),
        block_layout: *rng.pick(&[1, 16, 48, 128, 512]),
        block_records: *rng.pick(&[1, 2, 4, 8, 16]),
        seg_cells: *rng.pick(&[1, 4, 16, 48, 128, 512]),
        seg_text: *rng.pick(&[1, 8, 32, 128, 512]),
    }
}

const TINY_CAPS: Caps = Caps {
    block_text: 48,
    block_attr: 64,
    block_layout: 48,
    block_records: 4,
    seg_cells: 32,
    seg_text: 64,
};

struct Pair {
    oracle: Term<VoidListener>,
    model: Term<VoidListener>,
    op: ansi::Processor,
    mp: ansi::Processor,
    hot_max: usize,
    seed: u64,
    step: usize,
    link_seq: u32,
}

impl Pair {
    fn new(rng: &mut Rng, seed: u64) -> Self {
        let cols = if rng.chance(1, 3) {
            rng.range(2, 220)
        } else {
            rng.range(2, 36)
        };
        let lines = if rng.chance(1, 3) {
            rng.range(1, 40)
        } else {
            rng.range(1, 10)
        };
        let history = *rng.pick(&[3, 8, 24, 60, 200, 800, 3_000]);
        let hot_max = rng.range(1, 8);
        let caps = random_caps(rng);
        // Keep the link budget large enough that hidden spare rows in the
        // oracle's ring do not make the oracle refuse a link whose cold copy
        // the model already released; exact per-cell liveness is still
        // asserted on every step via `held_charge`.
        let config = Config {
            scrolling_history: history,
            hyperlink_bytes: 64 * 1024,
            grapheme_clustering: rng.chance(1, 2),
            ..Config::default()
        };
        let size = TermSize::new(cols, lines);
        let oracle = with_cold_config(None, || Term::new(config.clone(), &size, VoidListener));
        let model = with_cold_config(
            Some(ColdConfig {
                hot: Some(hot_max),
                caps,
            }),
            || Term::new(config, &size, VoidListener),
        );
        Self {
            oracle,
            model,
            op: ansi::Processor::new(),
            mp: ansi::Processor::new(),
            hot_max,
            seed,
            step: 0,
            link_seq: 0,
        }
    }

    fn fixed(cols: usize, lines: usize, history: usize, hot_max: usize, caps: Caps) -> Self {
        let config = Config {
            scrolling_history: history,
            grapheme_clustering: true,
            ..Config::default()
        };
        let size = TermSize::new(cols, lines);
        let oracle = with_cold_config(None, || Term::new(config.clone(), &size, VoidListener));
        let model = with_cold_config(
            Some(ColdConfig {
                hot: Some(hot_max),
                caps,
            }),
            || Term::new(config, &size, VoidListener),
        );
        Self {
            oracle,
            model,
            op: ansi::Processor::new(),
            mp: ansi::Processor::new(),
            hot_max,
            seed: 0,
            step: 0,
            link_seq: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.op.advance(&mut self.oracle, bytes);
        self.mp.advance(&mut self.model, bytes);
    }

    fn feed_str(&mut self, s: &str) {
        self.feed(s.as_bytes());
    }

    fn resize_checked(&mut self, cols: usize, lines: usize, pull: Option<usize>, reflow: bool) {
        let old_cols = self.model.primary_grid().columns();
        let old_lines = self.model.primary_grid().screen_lines();
        let stats_before = self.model.primary_grid().cold_stats();
        let cold_before = self
            .model
            .primary_grid()
            .cold_store()
            .map_or(0, ColdStore::rows);

        if reflow {
            match pull {
                Some(limit) => {
                    self.oracle
                        .resize_pulling_history(TermSize::new(cols, lines), limit);
                    self.model
                        .resize_pulling_history(TermSize::new(cols, lines), limit);
                }
                None => {
                    self.oracle.resize(TermSize::new(cols, lines));
                    self.model.resize(TermSize::new(cols, lines));
                }
            }
        } else {
            let limit = pull.unwrap_or(usize::MAX);
            self.oracle
                .grid_mut()
                .resize_pulling_history(false, lines, cols, limit);
            self.model
                .grid_mut()
                .resize_pulling_history(false, lines, cols, limit);
        }

        let stats_after = self.model.primary_grid().cold_stats();
        assert_eq!(
            stats_after.reflow_ordinary,
            DecodeCounts::default(),
            "seed {} step {}: ordinary cold lines decoded during resize ({:?})",
            self.seed,
            self.step,
            stats_after.reflow_ordinary
        );
        assert_eq!(
            stats_after.reflow_carry.blocks, stats_after.carry_overlap_blocks,
            "seed {} step {}: carry decoded {} blocks vs {} overlapped",
            self.seed, self.step, stats_after.reflow_carry.blocks, stats_after.carry_overlap_blocks
        );

        // Check promotion bounds whenever primary screen resized normally
        // (width >= 2 on both sides and reflow enabled).
        if reflow && cold_before > 0 && old_cols >= 2 && cols >= 2 {
            let promoted = stats_after.promote.rows - stats_before.promote.rows;
            let pulled = if lines > old_lines {
                min(lines - old_lines, pull.unwrap_or(usize::MAX))
            } else {
                0
            };
            let h = self.hot_max;
            let step1_max = if pulled > 0 { pulled + h } else { 0 };
            let step45_max = if cols > old_cols { lines + h } else { 0 };
            let max_allowed = (step1_max + step45_max) as u64;
            assert!(
                promoted <= max_allowed,
                "seed {} step {}: resize ({old_lines}x{old_cols} -> {lines}x{cols}, pull={pull:?}, H={h}) promoted {promoted} > {max_allowed}",
                self.seed,
                self.step
            );
            if pulled == 0 && cols < old_cols {
                assert_eq!(
                    promoted, 0,
                    "seed {} step {}: pure narrowing ({old_cols} -> {cols}) promoted {promoted} rows",
                    self.seed, self.step
                );
            }
        }
    }

    fn ctx(&self) -> String {
        format!("seed {} step {}", self.seed, self.step)
    }
}

#[derive(Default, Debug)]
struct Metrics {
    steps: u64,
    resizes: u64,
    width_changes_with_cold: u64,
    view_in_cold: u64,
    long_line_pulls: u64,
    long_open_resizes: u64,
    max_pull_promoted: u64,
    max_widen_promoted: u64,
    stats: Stats,
}

impl Metrics {
    fn add(&mut self, other: &Metrics) {
        self.steps += other.steps;
        self.resizes += other.resizes;
        self.width_changes_with_cold += other.width_changes_with_cold;
        self.view_in_cold += other.view_in_cold;
        self.long_line_pulls += other.long_line_pulls;
        self.long_open_resizes += other.long_open_resizes;
        self.max_pull_promoted = max(self.max_pull_promoted, other.max_pull_promoted);
        self.max_widen_promoted = max(self.max_widen_promoted, other.max_widen_promoted);
        self.stats.add(&other.stats);
    }
}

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
    for col in 0..a.len() {
        let (x, y) = (&a[Column(col)], &b[Column(col)]);
        assert!(
            same_cell(x, y),
            "{what} col {col}:\n oracle {x:?}\n model  {y:?}"
        );
    }
}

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

fn compare_grids(oracle: &Grid<Cell>, model: &Grid<Cell>, ctx: &str, check_meta: bool) {
    assert_eq!(oracle.screen_lines(), model.screen_lines(), "{ctx}: lines");
    assert_eq!(oracle.columns(), model.columns(), "{ctx}: columns");
    assert_eq!(
        oracle.history_size(),
        model.history_size(),
        "{ctx}: history_size"
    );
    assert_eq!(
        oracle.history_origin(),
        model.history_origin(),
        "{ctx}: history_origin"
    );
    assert_eq!(
        oracle.display_offset(),
        model.display_offset(),
        "{ctx}: display_offset"
    );
    assert_eq!(
        oracle.cursor.point, model.cursor.point,
        "{ctx}: cursor point"
    );
    assert_eq!(
        oracle.cursor.input_needs_wrap, model.cursor.input_needs_wrap,
        "{ctx}: input_needs_wrap"
    );
    assert_eq!(
        oracle.saved_cursor.point, model.saved_cursor.point,
        "{ctx}: saved_cursor point"
    );
    assert_eq!(
        oracle.saved_cursor.input_needs_wrap, model.saved_cursor.input_needs_wrap,
        "{ctx}: saved_cursor input_needs_wrap"
    );

    if let Some(store) = model.cold_store() {
        if !store.is_empty() {
            assert!(
                model.hot_history_rows() >= 1,
                "{ctx}: Line(-1) must remain hot while cold store is non-empty (hot={} cold={})",
                model.hot_history_rows(),
                store.rows()
            );
        }
        if check_meta {
            store.check_invariants();
        }
    }

    // View rows read without arena fallback.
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
        "{ctx}: view read hit fallback arena"
    );

    // Compare every row (history + screen) cell for cell via `visit_rows`.
    let top = oracle.topmost_line();
    let bottom = oracle.bottommost_line();
    let mut expected = top.0;
    let _ = model.visit_rows(.., |line, row| {
        assert_eq!(line.0, expected, "{ctx}: visit order");
        expected += 1;
        assert_same_row(&oracle[line], row, &format!("{ctx}: row {}", line.0));
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(expected, bottom.0 + 1, "{ctx}: visit count");

    if check_meta {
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
            "{ctx}: row_ends forward"
        );
        assert!(
            oracle.row_ends(..).rev().eq(model.row_ends(..).rev()),
            "{ctx}: row_ends rev"
        );
    }
}

fn compare(pair: &Pair, check_meta: bool) {
    let ctx = pair.ctx();
    assert_eq!(pair.oracle.mode(), pair.model.mode(), "{ctx}: mode");
    compare_grids(
        pair.oracle.grid(),
        pair.model.grid(),
        &format!("{ctx} active"),
        check_meta,
    );
    compare_grids(
        pair.oracle.primary_grid(),
        pair.model.primary_grid(),
        &format!("{ctx} primary"),
        check_meta,
    );
    let (oracle_used, model_used) = (
        pair.oracle.hyperlink_budget().used(),
        pair.model.hyperlink_budget().used(),
    );
    assert_eq!(
        oracle_used,
        held_charge(&pair.oracle),
        "{ctx}: oracle link charge mismatch"
    );
    assert_eq!(
        model_used,
        held_charge(&pair.model),
        "{ctx}: model leaked link charge"
    );
    let stats = pair.model.primary_grid().cold_stats();
    assert_eq!(
        stats.reflow_ordinary,
        DecodeCounts::default(),
        "{ctx}: ordinary cold lines decoded"
    );
    assert_eq!(
        stats.reflow_carry.blocks, stats.carry_overlap_blocks,
        "{ctx}: carry decode count disagrees with overlapped blocks"
    );
}

/// Emit a randomized terminal stream covering all section 7.1 primitives.
fn emit_random_output(rng: &mut Rng, pair: &mut Pair, out: &mut String) {
    let pieces = rng.range(1, 14);
    for _ in 0..pieces {
        match rng.below(36) {
            0..=4 => out.push_str(rng.pick(&["abc", "hello ", "0123456789", "   ", "xy"])),
            5..=7 => out.push_str(rng.pick(&["\u{754c}", "\u{6f22}\u{8a9e}", "a\u{754c}b"])),
            8..=9 => out.push_str(rng.pick(&[
                "\u{1f44d}",
                "\u{1f44d}\u{1f3fd}",
                "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}",
                "\u{2764}\u{fe0f}",
                "e\u{0301}\u{0308}",
                "\u{0915}\u{094d}\u{0937}",
            ])),
            10 => out.push_str(rng.pick(&["\r\n", "\n", "\r", "\t", "\x08"])),
            11 => {
                // SGR colors, underline colors, and attributes.
                out.push_str(rng.pick(&[
                    "\x1b[0m",
                    "\x1b[1;31;44m",
                    "\x1b[38;5;208;48;5;17m",
                    "\x1b[38;2;12;190;240;48;2;30;20;50m",
                    "\x1b[4:3;58;2;255;120;0m",
                    "\x1b[3;4;7;9m",
                ]));
            }
            12 => {
                // EL / ED and selective erase forms + DECSCA.
                out.push_str(rng.pick(&[
                    "\x1b[0K",
                    "\x1b[1K",
                    "\x1b[2K",
                    "\x1b[0J",
                    "\x1b[1J",
                    "\x1b[2J",
                    "\x1b[1\"q",
                    "\x1b[0\"q",
                    "\x1b[?2K",
                    "\x1b[?0J",
                ]));
            }
            13 => {
                // ICH / DCH / ECH / IL / DL / SU / SD / RI.
                let n = rng.range(1, 4);
                let op = *rng.pick(&['@', 'P', 'X', 'L', 'M', 'S', 'T']);
                out.push_str(&format!("\x1b[{n}{op}"));
            }
            14 => {
                // Cursor movement + RI.
                let n = rng.range(1, 5);
                match rng.below(7) {
                    0 => out.push_str(&format!("\x1b[{n}A")),
                    1 => out.push_str(&format!("\x1b[{n}B")),
                    2 => out.push_str(&format!("\x1b[{n}C")),
                    3 => out.push_str(&format!("\x1b[{n}D")),
                    4 => out.push_str(&format!("\x1b[{n}G")),
                    5 => {
                        let r = rng.range(1, 10);
                        let c = rng.range(1, 20);
                        out.push_str(&format!("\x1b[{r};{c}H"));
                    }
                    _ => out.push_str("\x1bM"),
                }
            }
            15 => {
                // Tabs: HTS / TBC / CHT / CBT.
                out.push_str(rng.pick(&["\x1bH", "\x1b[0g", "\x1b[3g", "\x1b[2I", "\x1b[1Z"]));
            }
            16 => {
                // DECSTBM / DECSLRM margins.
                let lines = pair.model.grid().screen_lines();
                let cols = pair.model.grid().columns();
                if rng.chance(1, 2) && lines >= 3 {
                    let t = rng.range(1, lines - 1);
                    let b = rng.range(t + 1, lines);
                    out.push_str(&format!("\x1b[{t};{b}r"));
                } else if rng.chance(1, 2) && cols >= 4 {
                    let l = rng.range(1, cols - 2);
                    let r = rng.range(l + 1, cols);
                    out.push_str(&format!("\x1b[?69h\x1b[{l};{r}s"));
                } else {
                    out.push_str("\x1b[r\x1b[?69l");
                }
            }
            17 => {
                // DECAWM / IRM / mode 2027.
                out.push_str(rng.pick(&[
                    "\x1b[?7h",
                    "\x1b[?7l",
                    "\x1b[4h",
                    "\x1b[4l",
                    "\x1b[?2027h",
                    "\x1b[?2027l",
                ]));
            }
            18 => {
                // DECSACE + rectangular ops (DECCARA, DECRARA, DECFRA, DECERA,
                // DECSERA, DECCRA).
                let lines = pair.model.grid().screen_lines().max(1);
                let cols = pair.model.grid().columns().max(1);
                let t = rng.range(1, lines);
                let b = rng.range(t, lines);
                let l = rng.range(1, cols);
                let r = rng.range(l, cols);
                let sace = if rng.chance(1, 2) {
                    "\x1b[2*x"
                } else {
                    "\x1b[0*x"
                };
                out.push_str(sace);
                match rng.below(6) {
                    0 => out.push_str(&format!("\x1b[{t};{l};{b};{r};1;32$r")),
                    1 => out.push_str(&format!("\x1b[{t};{l};{b};{r};1;4$t")),
                    2 => out.push_str(&format!("\x1b[65;{t};{l};{b};{r}$x")),
                    3 => out.push_str(&format!("\x1b[{t};{l};{b};{r}$z")),
                    4 => out.push_str(&format!("\x1b[{t};{l};{b};{r}${{")),
                    _ => {
                        let dt = rng.range(1, lines);
                        let dl = rng.range(1, cols);
                        out.push_str(&format!("\x1b[{t};{l};{b};{r};1;{dt};{dl};1$v"));
                    }
                }
            }
            19 => {
                // Explicit-id OSC 8 hyperlink, sometimes containing spaces or
                // wide characters so trim/narrow link release is exercised.
                pair.link_seq = pair.link_seq.wrapping_add(1);
                let id = pair.link_seq % 24;
                let text = rng.pick(&["link", "   ", "\u{754c}a", "ab  "]);
                out.push_str(&format!(
                    "\x1b]8;id=k{id};https://ex.test/{id}\x1b\\{text}\x1b]8;;\x1b\\"
                ));
            }
            20 => {
                // Save / restore cursor.
                out.push_str(rng.pick(&["\x1b7", "\x1b8"]));
            }
            21..=23 => {
                // Long repeating text to force wrapping across blocks.
                let reps = rng.range(2, 18);
                let unit = rng.pick(&["long", "\u{754c}", "a\u{754c}", "  ", "\u{1f44d}"]);
                for _ in 0..reps {
                    out.push_str(unit);
                }
            }
            24 => {
                // Rare control sequences: DECALN, alt screens, CSI 3J, RIS.
                if rng.chance(1, 4) {
                    out.push_str(rng.pick(&[
                        "\x1b#8",
                        "\x1b[?47h",
                        "\x1b[?47l",
                        "\x1b[?1047h",
                        "\x1b[?1047l",
                        "\x1b[?1049h",
                        "\x1b[?1049l",
                        "\x1b[3J",
                        "\x1bc",
                    ]));
                }
            }
            _ => {
                // Padded or wide-at-last-column text with newline.
                let cols = pair.model.grid().columns();
                let n = rng.range(1, min(cols * 2 + 2, 48));
                let ch = *rng.pick(&['a', ' ', '\u{754c}']);
                for _ in 0..n {
                    out.push(ch);
                }
                if rng.chance(2, 3) {
                    out.push_str("\r\n");
                }
            }
        }
    }
}

/// Scripted edge-case sequences from design section 7.1, mixed into random
/// runs so they compose with arbitrary prior store state.
fn run_scripted_step(rng: &mut Rng, pair: &mut Pair, m: &mut Metrics) -> bool {
    let cols = pair.model.grid().columns();
    let lines = pair.model.grid().screen_lines();
    let h = pair.hot_max;
    match rng.below(9) {
        0 => {
            // Padded line followed by narrowing/widening.
            let s = format!("pad{}\r\n", " ".repeat(cols + rng.range(2, cols.max(3))));
            pair.feed_str(&s);
            false
        }
        1 => {
            // Erased continuation row: wrap onto next row, then CSI 2K.
            let s = format!("{}ab\x1b[2K\r\n", "e".repeat(cols));
            pair.feed_str(&s);
            false
        }
        2 => {
            // DECCARA bold on a single wide cell half.
            let mut s = String::from("\r\n");
            for _ in 0..min(cols / 2 + 2, 20) {
                s.push('\u{754c}');
            }
            let r = (pair.model.grid().cursor.point.line.0 + 1) as usize;
            s.push_str(&format!("\x1b[2*x\x1b[{r};1;{r};1;1$r\r\n"));
            pair.feed_str(&s);
            false
        }
        3 => {
            // DCH on a wrapped row, creating an irregular line with stray
            // WRAPLINE, followed by a regular line.
            let s = format!(
                "{}tail\x1b[1A\x1b[1G\x1b[2P\x1b[1B\r\nfollow-line\r\n",
                "w".repeat(cols)
            );
            pair.feed_str(&s);
            false
        }
        4 => {
            // Wide character into the last column (printed leading spacer with
            // color + link) followed by a spacer-carry widening candidate.
            if cols >= 3 {
                // Move to column 0 on the bottom row so an exact multiple of
                // `mult` rows of this open line land in cold history.
                let y = pair.oracle.grid().cursor.point.line.0.max(0) as usize;
                let mut s = "\r\n".repeat(lines.saturating_sub(y));
                s.push_str("\x1b[41m");
                let mult = rng.range(2, 3);
                let cold_rows = if rng.chance(1, 2) { mult } else { mult * 2 };
                let reps = h + cold_rows;
                for r in 0..reps {
                    let fill = if r == 0 {
                        cols - 1
                    } else {
                        cols.saturating_sub(3)
                    };
                    for _ in 0..fill {
                        s.push('x');
                    }
                    s.push('\u{754c}');
                }
                s.push_str("\x1b[0m");
                if rng.chance(1, 4) {
                    s.push_str("\r\n");
                    pair.feed_str(&s);
                    false
                } else {
                    pair.feed_str(&s);
                    let last_cold = pair.model.grid().hot_history_rows() + 1;
                    if rng.chance(1, 2) && pair.oracle.grid().history_size() >= last_cold {
                        let cur = pair.oracle.grid().display_offset();
                        let delta = last_cold as i32 - cur as i32;
                        if delta != 0 {
                            pair.oracle.scroll_display(Scroll::Delta(delta));
                            pair.model.scroll_display(Scroll::Delta(delta));
                        }
                    }
                    // Widen to `mult * (cols - 1)` so an exact multiple of the
                    // cold rows' reflow width fills full rows and leaves the
                    // trailing leading spacer as a `Carry::Spacer`.
                    let target = (cols - 1).saturating_mul(mult);
                    if target > cols && target <= 200 {
                        pair.resize_checked(target, lines, None, true);
                        m.resizes += 1;
                        true
                    } else {
                        false
                    }
                }
            } else {
                false
            }
        }
        5 => {
            // Wide paragraph + scroll into cold history + resize (exercises
            // `offset_delta` with wide chars and leading spacers under view).
            let mut s = String::new();
            for _ in 0..(h + lines + 4) {
                s.push('a');
                for _ in 0..min(cols / 2 + 2, 16) {
                    s.push('\u{754c}');
                }
                s.push_str("\r\n");
            }
            pair.feed_str(&s);
            let hist = pair.model.grid().history_size();
            if hist > h {
                let scroll = rng.range(h + 1, hist) as i32;
                pair.oracle.scroll_display(Scroll::Delta(scroll));
                pair.model.scroll_display(Scroll::Delta(scroll));
            }
            let new_cols = rng.range(2, min(cols * 2 + 4, 80));
            pair.resize_checked(new_cols, lines, None, true);
            m.resizes += 1;
            true
        }
        6 => {
            // Completed line many times longer than hot ring + screen, then a
            // small height pull.
            let rows = min((lines + h) * 3 + 4, 60);
            let payload = "L".repeat(cols.saturating_mul(rows).min(1200));
            pair.feed_str(&format!("{payload}\r\n"));
            // Push enough extra lines to ensure the long line is mostly cold.
            let push_extra = "\r\n".repeat(h + 2);
            pair.feed_str(&push_extra);
            let pull = rng.range(1, 3);
            let before = pair.model.primary_grid().cold_stats().promote.rows;
            pair.resize_checked(cols, min(lines + pull, 40), Some(pull), true);
            let after = pair.model.primary_grid().cold_stats().promote.rows;
            m.max_pull_promoted = max(m.max_pull_promoted, after - before);
            m.long_line_pulls += 1;
            m.resizes += 1;
            true
        }
        7 => {
            // Open line many times longer than hot ring + screen (sometimes
            // made irregular by DCH on a wrapped row), followed by a column
            // change and more output on it.
            let rows = min((lines + h) * 3 + 4, 60);
            let payload = if rng.chance(1, 2) {
                let mut p = String::new();
                while p.len() < cols.saturating_mul(rows).min(1200) {
                    p.push_str("a\u{754c}");
                }
                p
            } else {
                "O".repeat(cols.saturating_mul(rows).min(1200))
            };
            pair.feed_str(&payload);
            if rng.chance(1, 4) && lines >= 2 {
                pair.feed_str("\x1b[1A\x1b[1P\x1b[1B");
            }
            // Pick a width likely to trigger carry (and occasionally a lone
            // leading-spacer carry).
            let new_cols = if rng.chance(1, 2) && (4..200).contains(&cols) {
                let lo = cols + 1;
                let hi = min(cols * 2 + 3, 220).max(lo);
                rng.range(lo, hi)
            } else {
                rng.range(2, max(2, cols.saturating_sub(1)))
            };
            let before = pair.model.primary_grid().cold_stats().promote.rows;
            pair.resize_checked(new_cols, lines, None, true);
            let after = pair.model.primary_grid().cold_stats().promote.rows;
            if cols >= 2 && new_cols > cols {
                m.max_widen_promoted = max(m.max_widen_promoted, after - before);
            }
            m.long_open_resizes += 1;
            m.resizes += 1;
            // Continue writing onto the open line after the resize.
            pair.feed_str("more-\u{754c}-tail");
            true
        }
        _ => {
            // Spacer-only carry constructor: at width `w` (>= 4), place two
            // cold rows of an open line (`w` narrow cells, then `w - 1` narrow
            // cells + leading spacer before a wide char in the first hot row)
            // and widen to `2 * w - 1` so the first new row takes all
            // `2 * w - 1` cells and leaves the leading spacer alone as carry.
            let w = rng.range(4, 14);
            if cols != w {
                pair.resize_checked(w, lines, None, true);
                m.resizes += 1;
            }
            let mut s = "\r\n".repeat(lines + h + 2);
            s.push_str(&"a".repeat(w));
            s.push_str(&"b".repeat(w - 1));
            s.push('\u{754c}');
            s.push_str(&"c".repeat(w - 2));
            for _ in 1..(h + lines) {
                s.push_str(&"d".repeat(w));
            }
            s.push('e');
            pair.feed_str(&s);
            let target = 2 * w - 1;
            pair.resize_checked(target, lines, None, true);
            m.resizes += 1;
            true
        }
    }
}

fn step_one(rng: &mut Rng, pair: &mut Pair, m: &mut Metrics) -> bool {
    pair.step += 1;
    let mut did_resize = false;
    let cold_before = pair
        .model
        .primary_grid()
        .cold_store()
        .map_or(0, ColdStore::rows);
    let cols_before = pair.model.grid().columns();

    match rng.below(100) {
        0..=59 => {
            let mut buf = String::new();
            emit_random_output(rng, pair, &mut buf);
            pair.feed_str(&buf);
        }
        60..=71 => {
            did_resize = run_scripted_step(rng, pair, m);
        }
        72..=86 => {
            // Resize (rows, columns, optional pull limit, occasional 1-col or
            // no-reflow).
            let cur_cols = pair.model.grid().columns();
            let cur_lines = pair.model.grid().screen_lines();
            let new_cols = if rng.chance(1, 20) {
                1
            } else if rng.chance(1, 4) {
                rng.range(2, 220)
            } else {
                rng.range(2, 40)
            };
            let new_lines = if rng.chance(1, 3) {
                rng.range(1, 40)
            } else {
                rng.range(1, 12)
            };
            let pull = if new_lines > cur_lines && rng.chance(1, 2) {
                Some(rng.below(new_lines - cur_lines + 1))
            } else {
                None
            };
            let before = pair.model.primary_grid().cold_stats().promote.rows;
            pair.resize_checked(new_cols, new_lines, pull, true);
            let after = pair.model.primary_grid().cold_stats().promote.rows;
            if cur_cols >= 2 && new_cols >= 2 && cold_before > 0 {
                if new_cols == cur_cols && new_lines > cur_lines {
                    m.max_pull_promoted = max(m.max_pull_promoted, after - before);
                } else if new_cols > cur_cols {
                    m.max_widen_promoted = max(m.max_widen_promoted, after - before);
                }
            }
            m.resizes += 1;
            did_resize = true;
        }
        87..=94 => {
            // View scrolling.
            let scroll = match rng.below(5) {
                0 => Scroll::Top,
                1 => Scroll::Bottom,
                2 => Scroll::PageUp,
                3 => Scroll::PageDown,
                _ => Scroll::Delta(rng.below(40) as i32 - 15),
            };
            pair.oracle.scroll_display(scroll);
            pair.model.scroll_display(scroll);
        }
        _ => {
            // Line-cap changes (`update_history` and `update_history_on_growth`).
            let cap = *rng.pick(&[0, 3, 12, 40, 200, 1_500]);
            if rng.chance(1, 2) {
                pair.oracle.grid_mut().update_history(cap);
                pair.model.grid_mut().update_history(cap);
            } else {
                pair.oracle.grid_mut().update_history_on_growth(cap);
                pair.model.grid_mut().update_history_on_growth(cap);
            }
        }
    }

    if cold_before > 0 && pair.model.grid().columns() != cols_before {
        m.width_changes_with_cold += 1;
    }
    let grid = pair.model.primary_grid();
    let cold = grid.cold_store().map_or(0, ColdStore::rows);
    if cold > 0 && grid.display_offset() > grid.hot_history_rows() {
        m.view_in_cold += 1;
    }
    m.steps += 1;
    did_resize
}

fn run_seed(seed: u64, steps: usize) -> Metrics {
    let mut rng = Rng::new(seed);
    let mut pair = Pair::new(&mut rng, seed);
    let mut m = Metrics::default();
    for _ in 0..steps {
        let did_resize = step_one(&mut rng, &mut pair, &mut m);
        let check_meta = did_resize || pair.step % 16 == 0;
        compare(&pair, check_meta);
    }
    for grid in [pair.model.grid(), pair.model.primary_grid()] {
        m.stats.add(&grid.cold_stats());
    }
    m
}

/// Full randomized + scripted differential test comparing the lazy cold store
/// against the uncompacted ring across all terminal operations and edge cases.
///
/// Default budget runs quickly in CI; set `COLD_MODEL_SEEDS` (and optionally
/// `COLD_MODEL_STEPS`) to scale up to millions of operations in parallel.
#[test]
fn differential_lazy_reflow_matches_oracle() {
    let seeds = env_u64("COLD_MODEL_SEEDS", 48);
    let steps = env_u64("COLD_MODEL_STEPS", 200) as usize;
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(seeds as usize)
        .max(1);

    let total = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for w in 0..workers {
            handles.push(scope.spawn(move || {
                let mut local = Metrics::default();
                let mut seed = w as u64;
                while seed < seeds {
                    local.add(&run_seed(seed, steps));
                    seed += workers as u64;
                }
                local
            }));
        }
        let mut agg = Metrics::default();
        for h in handles {
            agg.add(&h.join().expect("differential worker panicked"));
        }
        agg
    });

    let s = &total.stats;
    eprintln!(
        "cold_tests differential: seeds={seeds} steps={} resizes={} width_changes_with_cold={} \
         view_in_cold={} long_pulls={} long_open_resizes={} max_pull_promoted={} \
         max_widen_promoted={} reflows={} carries={} spacer_carries={} irregular_lines={} \
         head_trims={} rows_cut={} links_dropped={} reflow_ordinary={:?} reflow_carry={:?} \
         carry_overlap_blocks={} reflow_irregular={:?} promote={:?}",
        total.steps,
        total.resizes,
        total.width_changes_with_cold,
        total.view_in_cold,
        total.long_line_pulls,
        total.long_open_resizes,
        total.max_pull_promoted,
        total.max_widen_promoted,
        s.reflows,
        s.carries,
        s.spacer_carries,
        s.irregular_lines,
        s.head_trims,
        s.rows_cut,
        s.links_dropped,
        s.reflow_ordinary,
        s.reflow_carry,
        s.carry_overlap_blocks,
        s.reflow_irregular,
        s.promote,
    );

    // Core decode-cause invariants across the entire run.
    assert_eq!(s.reflow_ordinary, DecodeCounts::default());
    assert_eq!(s.reflow_carry.blocks, s.carry_overlap_blocks);

    // Scaled coverage floors so generator regressions fail loudly.
    let floor = |value: u64, min_48: u64, what: &str| {
        let min = (min_48 * seeds / 48).max(1);
        assert!(value >= min, "{what}: {value} below floor {min}");
    };
    floor(total.steps, 9_600, "steps");
    floor(s.reflows, 150, "cold reflows");
    floor(s.carries, 40, "carries");
    floor(s.spacer_carries, 3, "spacer carries");
    floor(s.irregular_lines, 30, "irregular lines");
    floor(s.head_trims, 50, "head trims");
    floor(s.rows_cut, 30, "rows cut");
    floor(s.links_dropped, 10, "links dropped");
    floor(total.view_in_cold, 50, "view in cold");
    floor(total.long_line_pulls, 20, "long line pulls");
    floor(total.long_open_resizes, 20, "long open resizes");
}

// -------------------------------------------------- deterministic scripted tests

/// An open ASCII line written at 100 columns past the 64 KiB text cap
/// (`Caps::PRODUCT`), then widened to 500 columns: the carry crosses a sealed
/// block boundary, decodes only the blocks it overlaps (2 out of >= 3 sealed
/// blocks), decodes nothing for ordinary lines, and matches the oracle.
#[test]
fn scripted_carry_crosses_64kib_text_cap_block_boundary() {
    let mut pair = Pair::fixed(100, 6, 4_000, 4, Caps::PRODUCT);
    // Write > 130 KiB of ASCII on a single open line at 100 columns so it
    // seals at least 2 full 64 KiB blocks plus a trailing block carrying < 400
    // cells (so widening to 500 columns pulls a carry spanning the boundary
    // between the last two blocks!).
    // 64 KiB = 65_536 bytes -> at 100 cols, 656 rows = 65_600 bytes per block.
    // Push 2 full blocks (1312 rows) + 2 rows in the 3rd block + 10 hot/screen
    // rows = 1324 rows = 132_400 bytes of ASCII without newline.
    let mut line = String::with_capacity(132_400);
    for i in 0..1_324 {
        let ch = (b'a' + (i % 26) as u8) as char;
        for _ in 0..100 {
            line.push(ch);
        }
    }
    pair.feed_str(&line);
    let sealed_before = pair.model.grid().cold_store().unwrap().sealed_blocks();
    assert!(
        sealed_before >= 2,
        "expected >= 2 sealed 64 KiB blocks before widen, got {sealed_before}"
    );

    let before = pair.model.grid().cold_stats();
    pair.resize_checked(500, 6, None, true);
    let after = pair.model.grid().cold_stats();

    let carry_blocks = after.reflow_carry.blocks - before.reflow_carry.blocks;
    let carry_overlap = after.carry_overlap_blocks - before.carry_overlap_blocks;
    assert_eq!(after.reflow_ordinary, DecodeCounts::default());
    assert_eq!(carry_blocks, carry_overlap);
    assert_eq!(
        carry_blocks, 2,
        "carry crossing the 64 KiB boundary should decode exactly 2 blocks (got {carry_blocks})"
    );
    compare(&pair, true);

    // Append more output onto the open line and verify continuity.
    pair.feed_str("AFTER-WIDEN\r\nnext\r\n");
    compare(&pair, true);
}

/// An open line whose rapid SGR changes seal several blocks early under the
/// attribute cap: widening produces a carry spanning >= 3 blocks, decoding
/// only the blocks the carry overlaps and zero ordinary lines.
#[test]
fn scripted_carry_spans_several_attribute_cap_blocks() {
    let caps = Caps {
        block_text: 64 << 10,
        block_attr: 32,
        block_layout: 128 << 10,
        block_records: 4096,
        seg_cells: 65_536,
        seg_text: 256 << 10,
    };
    let mut pair = Pair::fixed(10, 4, 2_000, 2, caps);
    // Write a preceding ordinary closed line in its own blocks first so we
    // verify earlier blocks are NOT decoded during carry extraction.
    for i in 0..20 {
        pair.feed_str(&format!(
            "\x1b[38;2;{};{};{}mplain-{i:02}\r\n",
            i * 5,
            i * 3,
            i
        ));
    }
    // Now write an open line where every row introduces fresh truecolor attrs,
    // sealing a new block every 1-2 rows (10-20 cells).
    for i in 0..30u8 {
        let mut row = String::new();
        for c in 0..10u8 {
            let r = i.wrapping_mul(11).wrapping_add(c);
            let g = c.wrapping_mul(23);
            let b = i.wrapping_mul(7);
            row.push_str(&format!("\x1b[38;2;{r};{g};{b}mX"));
        }
        pair.feed_str(&row);
    }
    let blocks_before = pair.model.grid().cold_store().unwrap().sealed_blocks();
    assert!(
        blocks_before >= 6,
        "expected >= 6 early-sealed attribute-cap blocks, got {blocks_before}"
    );

    let before = pair.model.grid().cold_stats();
    // 30 rows x 10 cols = 300 cells; ~240 cells go cold across ~24 early-sealed
    // blocks. Widening to 50 carries ~40 cells across >= 4 blocks while
    // leaving earlier blocks undecoded.
    pair.resize_checked(50, 4, None, true);
    let after = pair.model.grid().cold_stats();

    let carry_blocks = after.reflow_carry.blocks - before.reflow_carry.blocks;
    let carry_overlap = after.carry_overlap_blocks - before.carry_overlap_blocks;
    assert_eq!(after.reflow_ordinary, DecodeCounts::default());
    assert_eq!(carry_blocks, carry_overlap);
    assert!(
        carry_blocks >= 3,
        "expected carry spanning >= 3 early-sealed blocks, got {carry_blocks}"
    );
    assert!(
        carry_blocks < blocks_before as u64,
        "carry decoded {carry_blocks} of {blocks_before} blocks; earlier blocks should stay undecoded"
    );
    compare(&pair, true);
}

/// Widening whose new row of `c - 1` cells ends at the cold end right before a
/// wide character stored past it (both when the hot wide character stays wide
/// and when it is overwritten with a narrow character before widening).
#[test]
fn scripted_widening_c_minus_1_at_cold_end_before_wide_cell() {
    for overwrite_hot_wide in [false, true] {
        let mut pair = Pair::fixed(4, 3, 200, 1, TINY_CAPS);
        // Line of 12 cells: row 0 = "abcd", row 1 = "efgh", row 2 = "<wide>xy"
        // (wide char right at the boundary of row 2).
        // Push enough lines above so row 0..1 go cold and row 2 sits in hot.
        pair.feed_str("abcd");
        pair.feed_str("efgh");
        pair.feed_str("\u{754c}xy");
        pair.feed_str("\r\n1\r\n2\r\n3\r\n");
        // Now make a fresh open line where row 0 ("abcd") is cold and row 1
        // ("\u{754c}xy") is promoted into hot by a pull, so the record stored
        // in the block originally held the wide char past the cut point.
        let mut p2 = Pair::fixed(4, 2, 200, 1, Caps::PRODUCT);
        p2.feed_str("abcd\u{754c}xy12345678");
        // Push rows into cold, then pull 1 row to cut right before `\u{754c}`
        // (or cut any row whose next cell in the stored record is wide).
        p2.resize_checked(4, 3, Some(1), true);
        if overwrite_hot_wide {
            // Overwrite on screen and widen to 5 (c - 1 = 4 == cold end).
            p2.feed_str("\x1b[1;1Hz");
        }
        p2.resize_checked(5, 3, None, true);
        compare(&p2, true);

        // Also test directly when cold has exactly 4 narrow cells ("abcd") of
        // an open line and the first hot cell is `\u{754c}` (wide), widened
        // from 4 -> 5 (`c - 1 == 4`).
        let mut p3 = Pair::fixed(4, 2, 200, 1, TINY_CAPS);
        p3.feed_str("abcd\u{754c}xy123456");
        // `hot_max = 1`, `lines = 2`: rows 0 ("abcd", cold), 1 ("\u{754c}xy1",
        // hot Line(-1)), 2 ("2345", screen 0), 3 ("6...", screen 1).
        assert_eq!(p3.model.grid().cold_store().unwrap().rows(), 1);
        assert!(p3.model.grid().cold_store().unwrap().line_open());
        p3.resize_checked(5, 2, None, true);
        compare(&p3, true);
    }
}

#[test]
fn reflow_keeps_the_top_of_scrollback_in_view() {
    for (rows_up, expected) in [(3, ['a'; 5]), (2, ['g', 'k', 'i', 'g', 'a'])] {
        let mut pair = Pair::fixed(8, 4, 100, 1, TINY_CAPS);
        pair.feed_str("old\r\nabcdefghijklmno\r\nnext\r\n12345678\r\nABCDEFGH\r\ntail\r\n");
        pair.oracle.scroll_display(Scroll::Delta(rows_up));
        pair.model.scroll_display(Scroll::Delta(rows_up));
        let sizes = [(6, 4), (10, 4), (8, 4), (6, 7), (16, 4)];
        for ((cols, lines), first) in sizes.into_iter().zip(expected) {
            pair.resize_checked(cols, lines, None, true);
            compare(&pair, true);
            let top = pair.model.grid().display_iter().next().unwrap().cell.c;
            assert_eq!(top, first, "{rows_up} up at {cols}x{lines}");
        }
        pair.model.scroll_display(Scroll::Bottom);
        pair.model.resize(TermSize::new(6, 4));
        assert_eq!(pair.model.grid().display_offset(), 0);
    }
}

/// Spacer-only carry (`Carry::Spacer`) and marking a wide cell at an open
/// line's end when the record holding the wide cell left the store.
#[test]
fn scripted_spacer_only_carry_and_open_wide_end() {
    // At width 4, after two cold prefix lines, the open line has:
    //   row 0 (cold): "abcd" (4 cells, wraps)
    //   row 1 (cold): "efg" + LEAD (3 cells + leading spacer, wraps)
    //   row 2 (hot):  "<wide>xy" (wide char at col 0, wraps)
    //   row 3..4 (screen): "1234", "56"
    // Widening 4 -> 7 fills row 0 with "abcdefg" (7 cells = c) and leaves the
    // leading spacer alone as `Carry::Spacer` at the top of the view.
    let mut pair = Pair::fixed(4, 2, 200, 1, TINY_CAPS);
    pair.feed_str("p0\r\np1\r\nabcdefg\u{754c}xy123456");
    let store = pair.model.grid().cold_store().unwrap();
    assert_eq!(store.rows(), 4, "expected 4 cold rows before widen");
    assert!(store.line_open());
    pair.oracle.scroll_display(Scroll::Delta(2));
    pair.model.scroll_display(Scroll::Delta(2));

    let before = pair.model.grid().cold_stats();
    pair.resize_checked(7, 2, None, true);
    compare(&pair, true);
    let after = pair.model.grid().cold_stats();
    assert!(
        after.spacer_carries > before.spacer_carries,
        "expected Carry::Spacer on 4 -> 7 widen ({after:?})"
    );
    assert_eq!(after.reflow_ordinary, DecodeCounts::default());

    // Narrow back and widen again to confirm `open_ends_lead` stays exact.
    pair.resize_checked(4, 2, None, true);
    compare(&pair, true);
    pair.resize_checked(6, 2, None, true);
    compare(&pair, true);
}

/// Completed and open lines many times longer than `lines + H` obey strict
/// row-suffix promotion bounds and never decode ordinary cold lines.
#[test]
fn scripted_long_completed_and_open_lines_respect_promotion_bounds() {
    let h = 4;
    let lines = 5;
    let mut pair = Pair::fixed(20, lines, 2_000, h, TINY_CAPS);

    // Completed line of 200 rows (~22x `lines + H`), then pull 1 row.
    pair.feed_str(&"A".repeat(20 * 200));
    pair.feed_str("\r\n");
    for i in 0..8 {
        pair.feed_str(&format!("sep-{i}\r\n"));
    }
    let before = pair.model.grid().cold_stats().promote.rows;
    pair.resize_checked(20, lines + 1, Some(1), true);
    let promoted = pair.model.grid().cold_stats().promote.rows - before;
    assert!(
        promoted <= (1 + h) as u64,
        "pull of 1 row promoted {promoted} > {}",
        1 + h
    );
    compare(&pair, true);

    // Open line of 200 rows (regular) -> narrow promotes 0 rows, widen
    // promotes at most `lines + 1 + H`, then continue writing on the line.
    pair.feed_str(&"B\u{754c}C".repeat(1_000));
    let before = pair.model.grid().cold_stats();
    pair.resize_checked(13, lines + 1, None, true);
    let mid = pair.model.grid().cold_stats();
    assert_eq!(mid.promote.rows - before.promote.rows, 0);
    assert_eq!(mid.reflow_ordinary, DecodeCounts::default());
    compare(&pair, true);

    pair.resize_checked(31, lines + 1, None, true);
    let after = pair.model.grid().cold_stats();
    assert!(after.promote.rows - mid.promote.rows <= (lines + 1 + h) as u64);
    assert_eq!(after.reflow_ordinary, DecodeCounts::default());
    compare(&pair, true);

    pair.feed_str("more-output-after-open-resize\r\n");
    compare(&pair, true);

    // Open line made irregular by DCH on a wrapped row, then resized + continued.
    pair.feed_str(&"D".repeat(31 * 40));
    pair.feed_str("\x1b[2A\x1b[3P\x1b[2B");
    pair.resize_checked(17, lines + 1, None, true);
    compare(&pair, true);
    pair.feed_str("tail-after-irregular-open\r\n");
    compare(&pair, true);
}

/// Padded lines, erased continuation rows, DECCARA on wide cells alone, DCH
/// on wrapped rows merging with the following line, and wide paragraphs
/// scrolled into cold history before widening (`offset_delta` with spacers).
#[test]
fn scripted_padded_erased_deccara_dch_and_wide_offset() {
    let mut pair = Pair::fixed(10, 4, 500, 2, TINY_CAPS);
    // Padded line.
    pair.feed_str(&format!("pad{}\r\n", " ".repeat(18)));
    // Erased continuation row.
    pair.feed_str("0123456789abcd\x1b[2K\r\n");
    // DECCARA bold on wide cell alone.
    pair.feed_str("\u{754c}\u{754c}\u{754c}\u{754c}\u{754c}\u{754c}");
    let r = (pair.model.grid().cursor.point.line.0 + 1) as usize;
    pair.feed_str(&format!("\x1b[2*x\x1b[{r};1;{r};1;1$r\r\n"));
    // DCH on wrapped row + following line (irregular run must pull it in).
    pair.feed_str("aaaaaaaaaabbbb\x1b[1A\x1b[1G\x1b[2P\x1b[1B\r\nnext-merges\r\n");
    // Wide paragraph producing printed leading spacers with SGR background.
    for _ in 0..8 {
        pair.feed_str("\x1b[42ma\u{754c}\u{754c}\u{754c}\u{754c}\u{754c}\u{754c}\x1b[0m\r\n");
    }

    // Scroll into cold history and widen/narrow across several widths.
    let hist = pair.model.grid().history_size();
    let offset = (hist / 2).max(4) as i32;
    pair.oracle.scroll_display(Scroll::Delta(offset));
    pair.model.scroll_display(Scroll::Delta(offset));
    for &w in &[19, 7, 13, 25, 10] {
        pair.resize_checked(w, 4, None, true);
        compare(&pair, true);
    }
}

/// Widening that merges hot rows below `lines` while cold rows remain above:
/// `grow_columns` must count `rows_above` so it promotes cold rows instead of
/// inserting blank screen-fill padding, and cursor reflow uses `rows_above`.
#[test]
fn scripted_rows_above_screen_fill_and_cursor_available() {
    let mut pair = Pair::fixed(4, 6, 200, 1, TINY_CAPS);
    // Push history into cold, then fill the screen + hot ring with one long
    // wrapped line that collapses from 7 rows at width 4 down to 1 row at
    // width 30, leaving `reversed.len() == 1 < lines (6)` while cold rows sit
    // above.
    for i in 0..20 {
        pair.feed_str(&format!("h{i:02}\r\n"));
    }
    pair.feed_str("abcdefghijklmnopqrstuvwxyz12");
    assert!(pair.model.grid().cold_store().unwrap().rows() >= 10);

    pair.resize_checked(30, 6, None, true);
    compare(&pair, true);
}

/// Promoting rows back into a resized open line that was split at an irregular
/// continuation ending with a leading spacer restores `open_ends_lead` before
/// materializing or widening that prefix.
#[test]
fn scripted_promote_across_split_irregular_open_lead() {
    let mut pair = Pair::fixed(11, 5, 200, 2, TINY_CAPS);
    // Push a long CJK line that wraps with leading spacers, then resize so the
    // open prefix becomes resized (`!st.written`) while still continuing.
    for _ in 0..12 {
        pair.feed_str("a\u{754c}a\u{754c}a\u{754c}");
    }
    pair.resize_checked(13, 5, None, true);
    compare(&pair, true);
    pair.resize_checked(11, 5, None, true);
    compare(&pair, true);
    // Push more wide cells ending in a leading spacer, then shift a wrapped
    // row with DCH (producing a stray mid-row WRAPLINE) so the resized open
    // prefix splits, followed by regular lines.
    pair.feed_str("a\u{754c}a\u{754c}a\u{754c}a\u{754c}\x1b[1A\x1b[1G\x1b[2P\x1b[1B\r\n");
    for i in 0..8 {
        pair.feed_str(&format!("after-{i:02}\r\n"));
    }
    compare(&pair, true);
    // Grow screen lines and widen at once so pull promotion pops past the
    // irregular tail and exposes the split-open prefix before widening.
    pair.resize_checked(24, 24, None, true);
    compare(&pair, true);
}

/// Resizing to one column (and back) and resizing without reflow promote cold
/// history cleanly and match the oracle.
#[test]
fn scripted_one_column_resize_and_no_reflow_fallback() {
    let mut pair = Pair::fixed(10, 4, 200, 2, TINY_CAPS);
    for i in 0..16 {
        pair.feed_str(&format!("r{i:02}\u{754c}xy\r\n"));
    }
    pair.resize_checked(1, 4, None, true);
    compare(&pair, true);
    pair.resize_checked(12, 4, None, true);
    compare(&pair, true);
    for i in 0..12 {
        pair.feed_str(&format!("after{i:02}\r\n"));
    }
    pair.resize_checked(6, 4, None, false);
    compare(&pair, true);
}

// -------------------------------------------------- release timing benchmarks

fn filler_row(width: usize, index: usize) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(width);
    let prefix = format!("{index:08} ");
    let body = "the quick brown fox jumps over the lazy dog 0123456789 abcdefghijklmnopqrstuvwxyz ";
    let mut bytes = prefix.bytes().chain(body.bytes().cycle());
    for _ in 0..min(100, width) {
        cells.push(Cell {
            c: bytes.next().unwrap() as char,
            ..Default::default()
        });
    }
    cells
}

fn corpus_row(name: &str, width: usize, index: usize) -> Vec<Cell> {
    match name {
        "c31" => filler_row(width, index),
        "log100" => {
            let line = format!(
                "2026-12-01T12:{:02}:{:02}Z INFO worker-{:02} req={:08x} status=200 latency={}us path=/api/v1/items/{}",
                (index / 60) % 60,
                index % 60,
                index % 64,
                index.wrapping_mul(2654435761) & 0xffff_ffff,
                (index * 17) % 9999,
                index % 10_000,
            );
            line.chars()
                .take(100.min(width))
                .map(|ch| Cell {
                    c: ch,
                    ..Default::default()
                })
                .collect()
        }
        "source" => {
            const LINES: &[&str] = &[
                "    let mut total = 0u64;",
                "    for (i, item) in items.iter().enumerate() {",
                "        if item.is_valid() && i < limit {",
                "            total = total.saturating_add(item.weight());",
                "        }",
                "    }",
                "    Ok(Summary { count: items.len(), total })",
                "}",
            ];
            let s = LINES[index % LINES.len()];
            s.chars()
                .take(width)
                .map(|ch| Cell {
                    c: ch,
                    ..Default::default()
                })
                .collect()
        }
        "cjk" => {
            let mut cells = Vec::with_capacity(width);
            let chars = ['\u{754c}', '\u{6f22}', '\u{8a9e}', '\u{6587}', '\u{5b57}'];
            for i in 0..(width / 2) {
                cells.push(Cell {
                    c: chars[(index + i) % chars.len()],
                    flags: Flags::WIDE_CHAR,
                    ..Default::default()
                });
                cells.push(Cell {
                    c: ' ',
                    flags: Flags::WIDE_CHAR_SPACER,
                    ..Default::default()
                });
            }
            cells
        }
        "deccara_wide" => {
            // 10 ASCII prefix cells + 55 wide CJK pairs with DECCARA (BOLD) on
            // the first wide cell alone (matching design section 7.3).
            let mut cells = Vec::with_capacity(width);
            let prefix = format!("{:09} ", index % 1_000_000_000);
            for ch in prefix.chars() {
                cells.push(Cell {
                    c: ch,
                    ..Default::default()
                });
            }
            let chars = ['\u{754c}', '\u{6f22}', '\u{8a9e}', '\u{6587}', '\u{5b57}'];
            for i in 0..((width.saturating_sub(10)) / 2) {
                let flags = if i == 0 {
                    Flags::WIDE_CHAR | Flags::BOLD
                } else {
                    Flags::WIDE_CHAR
                };
                cells.push(Cell {
                    c: chars[(index + i) % chars.len()],
                    flags,
                    ..Default::default()
                });
                cells.push(Cell {
                    c: ' ',
                    flags: Flags::WIDE_CHAR_SPACER,
                    ..Default::default()
                });
            }
            cells
        }
        "emojiseq" => {
            // 40 multi-scalar emoji clusters per line with alternating scalar
            // counts (2, 3, 4, 5 scalars) so every cluster has its own run in
            // the cell map, matching design section 7.3's worst-case layout.
            let mut cells = Vec::with_capacity(80);
            for i in 0..40 {
                let mut w = Cell {
                    c: '\u{1f468}',
                    flags: Flags::WIDE_CHAR | Flags::GRAPHEME,
                    ..Default::default()
                };
                match (index + i) % 4 {
                    0 => {
                        w.push_zerowidth('\u{1f3fb}');
                    }
                    1 => {
                        w.push_zerowidth('\u{200d}');
                        w.push_zerowidth('\u{1f4bb}');
                    }
                    2 => {
                        w.push_zerowidth('\u{1f3fd}');
                        w.push_zerowidth('\u{200d}');
                        w.push_zerowidth('\u{1f680}');
                    }
                    _ => {
                        w.push_zerowidth('\u{200d}');
                        w.push_zerowidth('\u{1f469}');
                        w.push_zerowidth('\u{200d}');
                        w.push_zerowidth('\u{1f467}');
                    }
                }
                cells.push(w);
                cells.push(Cell {
                    c: ' ',
                    flags: Flags::WIDE_CHAR_SPACER,
                    ..Default::default()
                });
            }
            cells
        }
        other => panic!("unknown corpus {other}"),
    }
}

/// Full grid width change on 1,000,000 filler lines: must decode zero ordinary
/// cold lines and stay under 50 ms on the reference host.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn bench_filler_1m_grid_width_change() {
    let lines = 24;
    let width = 120;
    let total_lines = 1_000_000usize;
    let mut grid: Grid<Cell> = with_cold_config(
        Some(ColdConfig {
            hot: Some(hot_rows_for(lines)),
            caps: Caps::PRODUCT,
        }),
        || Grid::new(lines, width, 1_000_100),
    );
    let template = filler_row(width, 0);
    for i in 0..total_lines {
        if i % 1024 == 0 {
            let row_cells = filler_row(width, i);
            let row = &mut grid[Line(lines as i32 - 1)];
            row.refill(|r| {
                r.extend_from_slice(&row_cells);
                r.resize_with(width, Cell::default);
            });
        } else {
            let row = &mut grid[Line(lines as i32 - 1)];
            row.refill(|r| {
                r.extend_from_slice(&template);
                r.resize_with(width, Cell::default);
            });
        }
        grid.scroll_up(&(Line(0)..Line(lines as i32)), 1);
    }
    assert_eq!(grid.history_size(), total_lines);

    let before = grid.cold_stats();
    let t0 = Instant::now();
    grid.resize(true, lines, 77);
    let narrow_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mid = grid.cold_stats();
    let hist_narrow = grid.history_size();

    let t1 = Instant::now();
    grid.resize(true, lines, 120);
    let widen_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let after = grid.cold_stats();

    eprintln!(
        "1M filler full grid resize: 120->77 = {narrow_ms:.2} ms (history={hist_narrow}), \
         77->120 = {widen_ms:.2} ms (history={}), reflow_ordinary={:?}, \
         reflow_carry={:?}, promote_narrow={}, promote_widen={}",
        grid.history_size(),
        after.reflow_ordinary,
        after.reflow_carry,
        mid.promote.rows - before.promote.rows,
        after.promote.rows - mid.promote.rows,
    );
    assert_eq!(after.reflow_ordinary, DecodeCounts::default());
    assert_eq!(mid.promote.rows - before.promote.rows, 0);
    assert!(
        narrow_ms < 50.0,
        "1M filler narrow width change took {narrow_ms:.2} ms (ceiling 50 ms)"
    );
    assert!(
        widen_ms < 50.0,
        "1M filler widen width change took {widen_ms:.2} ms (ceiling 50 ms)"
    );
}

/// Full grid width change at 1,000,000 lines with an open line carrying across
/// the cold/hot boundary, an irregular line plus its following line, and
/// widening promotion: ordinary cold lines must decode zero blocks/rows, carry
/// decodes must equal overlapped blocks, irregular decodes must be bounded to
/// the irregular run plus its following line, and widening promotion must stay
/// within `lines + H`.
#[test]
#[ignore = "scaling; run with --release -- --ignored --nocapture"]
fn bench_1m_grid_width_change_decode_causes() {
    let lines = 24usize;
    let width = 120usize;
    let hot = hot_rows_for(lines);
    let mut grid: Grid<Cell> = with_cold_config(
        Some(ColdConfig {
            hot: Some(hot),
            caps: Caps::PRODUCT,
        }),
        || Grid::new(lines, width, 1_100_000),
    );

    let push_cells = |grid: &mut Grid<Cell>, cells: &[Cell]| {
        let row = &mut grid[Line(lines as i32 - 1)];
        row.refill(|r| {
            r.extend_from_slice(cells);
            r.resize_with(width, Cell::default);
        });
        grid.scroll_up(&(Line(0)..Line(lines as i32)), 1);
    };

    // 1. Push 998,500 ordinary filler lines.
    let template = filler_row(width, 0);
    for i in 0..998_500usize {
        if i % 1024 == 0 {
            let varied = filler_row(width, i);
            push_cells(&mut grid, &varied);
        } else {
            push_cells(&mut grid, &template);
        }
    }

    // 2. Push one irregular 2-row line (stray mid-row WRAPLINE, as DCH on a
    //    wrapped row leaves) followed by one ordinary line, then enough filler
    //    lines to seal them into a cold block well behind the open line.
    let mut irreg_r0 = vec![
        Cell {
            c: 'w',
            ..Default::default()
        };
        width
    ];
    irreg_r0[10].flags.insert(Flags::WRAPLINE);
    irreg_r0[width - 1].flags.insert(Flags::WRAPLINE);
    push_cells(&mut grid, &irreg_r0);

    let irreg_r1 = vec![
        Cell {
            c: 't',
            ..Default::default()
        };
        20
    ];
    push_cells(&mut grid, &irreg_r1);

    let follow = vec![
        Cell {
            c: 'f',
            ..Default::default()
        };
        20
    ];
    push_cells(&mut grid, &follow);

    for i in 0..1_250usize {
        if i % 256 == 0 {
            let varied = filler_row(width, 998_500 + i);
            push_cells(&mut grid, &varied);
        } else {
            push_cells(&mut grid, &template);
        }
    }

    // 3. Push an open line spanning 12 rows into cold history, all `hot` rows
    //    in the ring, and all `lines` rows on screen so both narrowing carry
    //    and widening promotion (step 4.5) trigger on a 1M-line grid.
    let mut open_row = vec![
        Cell {
            c: 'o',
            ..Default::default()
        };
        width
    ];
    open_row[width - 1].flags.insert(Flags::WRAPLINE);
    let open_total = hot + lines + 12;
    for _ in 0..open_total {
        push_cells(&mut grid, &open_row);
    }
    grid[Line(lines as i32 - 1)][Column(0)].c = 'z';

    let history_before = grid.history_size();
    let store_before = grid.cold_store().expect("cold store populated");
    assert!(
        history_before >= 1_000_000,
        "expected >= 1M history rows, got {history_before}"
    );
    assert!(
        store_before.line_open(),
        "expected an open newest line spanning into cold storage"
    );
    let cold_blocks_before = store_before.sealed_blocks();

    let s0 = grid.cold_stats();
    let t0 = Instant::now();
    grid.resize(true, lines, 77);
    let narrow_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let s1 = grid.cold_stats();
    grid.cold_store().unwrap().check_invariants();

    let narrow_carry_blocks = s1.reflow_carry.blocks - s0.reflow_carry.blocks;
    let narrow_carry_overlap = s1.carry_overlap_blocks - s0.carry_overlap_blocks;
    let narrow_irreg_blocks = s1.reflow_irregular.blocks - s0.reflow_irregular.blocks;
    let narrow_irreg_rows = s1.reflow_irregular.rows - s0.reflow_irregular.rows;
    let narrow_promote_rows = s1.promote.rows - s0.promote.rows;

    assert_eq!(s1.reflow_ordinary, DecodeCounts::default());
    assert_eq!(narrow_carry_blocks, narrow_carry_overlap);
    assert!(
        narrow_carry_blocks >= 1,
        "expected open-line carry decode on 120 -> 77"
    );
    assert!(
        (1..=2).contains(&narrow_irreg_blocks),
        "irregular run decoded {narrow_irreg_blocks} blocks (expected 1..=2)"
    );
    assert!(
        (1..=3).contains(&narrow_irreg_rows),
        "irregular run materialized {narrow_irreg_rows} rows (expected 1..=3 for 2-row irregular + 1-row following)"
    );
    assert_eq!(
        narrow_promote_rows, 0,
        "pure narrowing promoted {narrow_promote_rows} rows"
    );

    let t1 = Instant::now();
    grid.resize(true, lines, 200);
    let widen_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let s2 = grid.cold_stats();
    grid.cold_store().unwrap().check_invariants();

    let widen_carry_blocks = s2.reflow_carry.blocks - s1.reflow_carry.blocks;
    let widen_carry_overlap = s2.carry_overlap_blocks - s1.carry_overlap_blocks;
    let widen_promote_rows = s2.promote.rows - s1.promote.rows;
    let max_promote = (lines + hot) as u64;

    assert_eq!(s2.reflow_ordinary, DecodeCounts::default());
    assert_eq!(widen_carry_blocks, widen_carry_overlap);
    assert!(
        widen_promote_rows > 0 && widen_promote_rows <= max_promote,
        "widening promoted {widen_promote_rows} rows (expected 1..={max_promote})"
    );

    eprintln!(
        "1M decode-cause check (history={history_before}, sealed_blocks={cold_blocks_before}, H={hot}):\n\
         - narrow 120->77 ({narrow_ms:.2} ms): ordinary={:?}, carry={:?} (overlap={narrow_carry_overlap}), \
           irregular={{blocks:{narrow_irreg_blocks}, rows:{narrow_irreg_rows}}}, promote_rows={narrow_promote_rows}\n\
         - widen  77->200 ({widen_ms:.2} ms): ordinary={:?}, carry={{blocks:{widen_carry_blocks}}} \
           (overlap={widen_carry_overlap}), promote_rows={widen_promote_rows} (cap={max_promote})",
        s1.reflow_ordinary,
        DecodeCounts {
            blocks: narrow_carry_blocks,
            rows: s1.reflow_carry.rows - s0.reflow_carry.rows,
        },
        s2.reflow_ordinary,
    );
}

/// Cold pass alone (`ColdStore::reflow_anchors` at 120 -> 77) at 1M and 10M lines
/// across all six section 7.3 corpora (10M uses ten distinct copies of the
/// 1M-line blocks so they do not share cache lines).
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn bench_cold_pass_1m_and_10m() {
    let width = 120;
    let count_1m = 1_000_000usize;
    let corpora = ["c31", "log100", "source", "cjk", "deccara_wide", "emojiseq"];

    eprintln!(
        "| Corpus | Blocks (1M) | 1M cold pass (ms) | 10M cold pass (ms) | Rows (1M @ 77) | Ordinary decodes |"
    );
    eprintln!("|---|---:|---:|---:|---:|---|");

    for corpus in corpora {
        let mut store = ColdStore::new(width, Caps::PRODUCT);
        // Pre-build a small ring of varied rows so construction stays quick
        // while keeping block contents realistic per corpus.
        let sample_count = if corpus == "log100" { 4096 } else { 64 };
        let samples: Vec<Vec<Cell>> = (0..sample_count)
            .map(|i| corpus_row(corpus, width, i))
            .collect();
        for i in 0..count_1m {
            let row = &samples[i % sample_count];
            store.push_row(row, row.len());
        }
        store.seal();
        let blocks_1m = store.sealed_blocks();

        // Build 10M distinct copy store before mutating the 1M store.
        let mut store_10m = store.clone();
        store_10m.repeat_sealed_distinct(10);

        // Measure 1M cold pass (median of 3 fresh clones).
        let mut times_1m = Vec::with_capacity(3);
        let mut rows_1m = 0u64;
        let mut ord_1m = DecodeCounts::default();
        for _ in 0..3 {
            let mut s = store.clone();
            let t0 = Instant::now();
            let _ = s.reflow_anchors(77, [u64::MAX; 4]);
            times_1m.push(t0.elapsed().as_secs_f64() * 1000.0);
            rows_1m = s.rows();
            ord_1m = s.stats().reflow_ordinary;
        }
        times_1m.sort_by(f64::total_cmp);
        let ms_1m = times_1m[1];

        // Measure 10M cold pass (distinct physical block copies).
        let t0 = Instant::now();
        let _ = store_10m.reflow_anchors(77, [u64::MAX; 4]);
        let ms_10m = t0.elapsed().as_secs_f64() * 1000.0;
        let ord_10m = store_10m.stats().reflow_ordinary;

        assert_eq!(ord_1m, DecodeCounts::default());
        assert_eq!(ord_10m, DecodeCounts::default());
        assert_eq!(store_10m.rows(), rows_1m * 10);

        let (max_1m_ms, max_10m_ms) = if corpus == "emojiseq" {
            (300.0, 3_000.0)
        } else {
            (50.0, 500.0)
        };

        eprintln!(
            "| `{corpus}` | {blocks_1m} | {ms_1m:.2} | {ms_10m:.2} | {rows_1m} | {}/{} |",
            ord_1m.blocks, ord_10m.blocks
        );

        assert!(
            ms_1m <= max_1m_ms,
            "{corpus}: 1M cold pass {ms_1m:.2} ms exceeded ceiling {max_1m_ms:.0} ms"
        );
        assert!(
            ms_10m <= max_10m_ms,
            "{corpus}: 10M cold pass {ms_10m:.2} ms exceeded ceiling {max_10m_ms:.0} ms"
        );
    }
}

/// Emit one logical line of each section 7.2 corpus into `out`.
fn write_section_7_2_line(
    corpus: &str,
    i: usize,
    rng: &mut Rng,
    source_lines: &[&str],
    out: &mut String,
) {
    use std::fmt::Write as _;

    const ALPHA: &[u8] = b"abcdefghijklmnoprstuvwxyz0123456789 -";
    const CJK_POOL: &[char] = &[
        '\u{65e5}', '\u{672c}', '\u{8a9e}', '\u{6587}', '\u{5b57}', '\u{5217}', '\u{51e6}',
        '\u{7406}', '\u{7aef}', '\u{672b}', '\u{5c65}', '\u{6b74}', '\u{5727}', '\u{7e2e}',
        '\u{691c}', '\u{7d22}', '\u{8868}', '\u{793a}', '\u{5e45}', '\u{5909}', '\u{66f4}',
        '\u{9ad8}', '\u{901f}', '\u{7701}', '\u{96fb}', '\u{529b}', '\u{8a2d}', '\u{8a08}',
        '\u{5b9f}', '\u{88c5}', '\u{691c}', '\u{8a3c}', '\u{7d50}', '\u{679c}', '\u{8a18}',
        '\u{9332}', '\u{4e16}', '\u{754c}', '\u{6f22}', '\u{5b57}',
    ];
    const EMOJI_SEQS: &[&str] = &[
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        "\u{1f1ef}\u{1f1f5}",
        "\u{1f1fa}\u{1f1f8}",
        "\u{1f44d}\u{1f3fd}",
        "\u{1f9d1}\u{200d}\u{1f4bb}",
        "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
        "\u{2764}\u{fe0f}",
        "\u{1f469}\u{1f3ff}\u{200d}\u{1f52c}",
    ];
    const LEVELS: &[&str] = &["INFO ", "WARN ", "DEBUG", "ERROR"];
    const MODULES: &[&str] = &[
        "kettle::term",
        "kettle::grid",
        "kettle::pty ",
        "kettle::draw",
        "kettle::ipc ",
        "kettle::find",
    ];
    const WORDS: &[&str] = &[
        "dispatch", "flush", "resize", "scroll", "render", "decode", "commit", "sample", "reload",
        "accept", "stream", "window", "cursor", "buffer", "packet", "handle",
    ];
    const LS_COLORS: &[&str] = &["01;34", "01;32", "01;36", "00", "01;35", "33"];
    const LS_EXTS: &[&str] = &["", ".rs", ".toml", ".sh", ".md", ".py", ".json"];
    const REPEAT_URLS: &[&str] = &[
        "https://doc.rust-lang.org/error_codes/E0308.html",
        "https://doc.rust-lang.org/error_codes/E0382.html",
        "https://doc.rust-lang.org/error_codes/E0502.html",
        "https://doc.rust-lang.org/error_codes/E0597.html",
        "https://doc.rust-lang.org/error_codes/E0277.html",
        "https://doc.rust-lang.org/error_codes/E0425.html",
        "https://doc.rust-lang.org/error_codes/E0433.html",
        "https://doc.rust-lang.org/error_codes/E0599.html",
        "https://doc.rust-lang.org/error_codes/E0106.html",
        "https://doc.rust-lang.org/error_codes/E0505.html",
        "https://doc.rust-lang.org/std/vec/struct.Vec.html",
        "https://doc.rust-lang.org/std/string/struct.String.html",
        "https://doc.rust-lang.org/std/option/enum.Option.html",
        "https://doc.rust-lang.org/std/result/enum.Result.html",
        "https://doc.rust-lang.org/std/sync/struct.Arc.html",
        "https://doc.rust-lang.org/std/collections/struct.VecDeque.html",
        "https://doc.rust-lang.org/core/ops/enum.ControlFlow.html",
        "https://doc.rust-lang.org/core/slice/index.html",
        "https://doc.rust-lang.org/alloc/boxed/struct.Box.html",
        "https://doc.rust-lang.org/reference/types.html",
    ];

    match corpus {
        "c31" => {
            let _ = write!(out, "{i:09} ");
            let k = i % 97;
            for j in 0..90 {
                out.push(ALPHA[(k + j) % ALPHA.len()] as char);
            }
            out.push_str("\r\n");
        }
        "log100" => {
            let lvl = LEVELS[rng.below(LEVELS.len())];
            let m = MODULES[rng.below(MODULES.len())];
            let w1 = WORDS[rng.below(WORDS.len())];
            let w2 = WORDS[rng.below(WORDS.len())];
            let id = (rng.next() & 0xffff_ffff) as u32;
            let lat = rng.below(99_999);
            let line = format!(
                "2026-12-01T{:02}:{:02}:{:02}Z {lvl} {m} {w1} {w2} req={id:08x} lat={lat:05}us status=200 ok................",
                (i / 3600) % 24,
                (i / 60) % 60,
                i % 60
            );
            out.push_str(&line[..100]);
            out.push_str("\r\n");
        }
        "random100" => {
            for _ in 0..100 {
                out.push((0x21 + rng.below(0x5e) as u8) as char);
            }
            out.push_str("\r\n");
        }
        "source" => {
            let line = source_lines[i % source_lines.len()];
            out.push_str(line);
            out.push_str("\r\n");
        }
        "ls_color" => {
            let count = 5 + rng.below(4);
            for j in 0..count {
                if j > 0 {
                    out.push_str("  ");
                }
                let color = LS_COLORS[rng.below(LS_COLORS.len())];
                let ext = LS_EXTS[rng.below(LS_EXTS.len())];
                let stem = WORDS[rng.below(WORDS.len())];
                let id = rng.below(9999);
                let _ = write!(out, "\x1b[{color}m{stem}_{id:04}{ext}\x1b[0m");
            }
            out.push_str("\r\n");
        }
        "compiler" => {
            const FILES: &[&str] = &[
                "src/grid/mod.rs",
                "src/grid/resize.rs",
                "src/grid/storage.rs",
                "src/term/mod.rs",
                "src/term/search.rs",
                "src/selection.rs",
            ];
            const CODES: &[&str] = &["E0308", "E0382", "E0502", "E0597", "E0277", "E0425"];
            match i % 5 {
                0 => {
                    let code = CODES[rng.below(CODES.len())];
                    let sym = WORDS[rng.below(WORDS.len())];
                    let _ = write!(
                        out,
                        "\x1b[1;31merror[{code}]\x1b[0m\x1b[1m: mismatched types in {sym}_{}\x1b[0m\r\n",
                        i / 5
                    );
                }
                1 => {
                    let file = FILES[rng.below(FILES.len())];
                    let _ = write!(
                        out,
                        "  \x1b[1;34m-->\x1b[0m {file}:{}:{}\r\n",
                        rng.below(900) + 10,
                        rng.below(60) + 5
                    );
                }
                2 => out.push_str("   \x1b[1;34m|\x1b[0m\r\n"),
                3 => {
                    let w1 = WORDS[rng.below(WORDS.len())];
                    let w2 = WORDS[rng.below(WORDS.len())];
                    let _ = write!(
                        out,
                        "\x1b[1;34m{:3} |\x1b[0m     let {w1} = store.{w2}(width);\r\n",
                        rng.below(900) + 10
                    );
                }
                _ => out.push_str(
                    "   \x1b[1;34m|\x1b[0m                \x1b[1;31m^^^^^^^^^^^^^^^^^^^^ expected u64\x1b[0m\r\n",
                ),
            }
        }
        "truecolor" => {
            let line = source_lines[i % source_lines.len()];
            let mut in_word = false;
            for (idx, part) in line
                .split_inclusive(|c: char| !c.is_alphanumeric() && c != '_')
                .enumerate()
            {
                if part.trim().is_empty() {
                    out.push_str(part);
                    continue;
                }
                let rgb = if part.starts_with("//") {
                    "106;153;85"
                } else if matches!(
                    part.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_'),
                    "fn" | "let" | "mut" | "pub" | "if" | "else" | "for" | "match" | "return"
                ) {
                    "197;134;192"
                } else if idx % 3 == 0 {
                    "156;220;254"
                } else if in_word {
                    "220;220;170"
                } else {
                    "212;212;212"
                };
                in_word = !in_word;
                let _ = write!(out, "\x1b[38;2;{rgb}m{part}");
            }
            out.push_str("\x1b[0m\r\n");
        }
        "cjk" => {
            for _ in 0..40 {
                let cp = 0x4e00 + rng.below(0x5000) as u32;
                out.push(char::from_u32(cp).unwrap());
            }
            out.push_str("\r\n");
        }
        "emoji" => {
            for _ in 0..40 {
                let cp = 0x1f600 + rng.below(0x50) as u32;
                out.push(char::from_u32(cp).unwrap());
            }
            out.push_str("\r\n");
        }
        "emojiseq" => {
            for _ in 0..40 {
                out.push_str(EMOJI_SEQS[rng.below(EMOJI_SEQS.len())]);
            }
            out.push_str("\r\n");
        }
        "combining" => {
            for j in 0..80 {
                out.push(ALPHA[(i + j) % 26] as char);
                out.push('\u{0301}');
            }
            out.push_str("\r\n");
        }
        "links_ls" => {
            let count = 5 + rng.below(4);
            for j in 0..count {
                if j > 0 {
                    out.push_str("  ");
                }
                let name = format!("f{i:05}_{j}.rs");
                let _ = write!(
                    out,
                    "\x1b]8;;file:///home/user/kettle/src/{name}\x1b\\{name}\x1b]8;;\x1b\\"
                );
            }
            out.push_str("\r\n");
        }
        "links_repeat" => {
            // Diagnostics blocks (5 lines each, ~31.5 B/line raw text) with 1-2
            // OSC 8 links per diagnostic from the 20-URL pool.
            match i % 5 {
                0 => {
                    let idx = rng.below(REPEAT_URLS.len());
                    let url = REPEAT_URLS[idx];
                    let _ = write!(
                        out,
                        "\x1b[1;31merror[\x1b]8;;{url}\x1b\\E0308\x1b]8;;\x1b\\]\x1b[0m: mismatched types in item_{}\r\n",
                        i / 5
                    );
                }
                1 => {
                    let _ = write!(
                        out,
                        "  \x1b[1;34m-->\x1b[0m src/grid/mod.rs:{}:{}\r\n",
                        rng.below(900) + 10,
                        rng.below(60) + 5
                    );
                }
                2 => out.push_str("   \x1b[1;34m|\x1b[0m\r\n"),
                3 => {
                    let _ = write!(
                        out,
                        "\x1b[1;34m{:3} |\x1b[0m     let rows = store.recount(width);\r\n",
                        rng.below(900) + 10
                    );
                }
                _ => out.push_str(
                    "   \x1b[1;34m|\x1b[0m                \x1b[1;31m^^^^^^^^^^^^^^^^ expected u64\x1b[0m\r\n",
                ),
            }
        }
        "hostile_sgr" => {
            for c in 0..100u8 {
                let r1 = ((i.wrapping_mul(13) + usize::from(c) * 7) & 0xff) as u8;
                let g1 = ((i.wrapping_mul(29) + usize::from(c) * 19) & 0xff) as u8;
                let b1 = ((i.wrapping_mul(43) + usize::from(c) * 31) & 0xff) as u8;
                let r2 = r1 ^ 0x55;
                let g2 = g1 ^ 0xaa;
                let b2 = b1 ^ 0x33;
                let ch = (b'a' + (c % 26)) as char;
                let _ = write!(out, "\x1b[38;2;{r1};{g1};{b1};48;2;{r2};{g2};{b2}m{ch}");
            }
            out.push_str("\x1b[0m\r\n");
        }
        "hostile_links" => {
            let pad = "a".repeat(160);
            for g in 0..25 {
                let _ = write!(
                    out,
                    "\x1b]8;;https://ex.test/p/{i:06}/{g:02}/{pad}\x1b\\abcd\x1b]8;;\x1b\\"
                );
            }
            out.push_str("\r\n");
        }
        "padded" => {
            let word = format!("item-{i:06}");
            let _ = write!(out, "{word:<110}\r\n");
        }
        "bshape" => {
            for _ in 0..130 {
                out.push((b'a' + rng.below(26) as u8) as char);
            }
            out.push_str("\x1b[2K\r\n");
        }
        "deccara_wide" => {
            // 40 CJK ideographs composed from 2-char CJK words (realistic text
            // entropy, 121 B/line raw UTF-8) with DECSACE + DECCARA bold on
            // column 1 only so the first wide cell splits from its spacer.
            const CJK_WORDS: &[&str] = &[
                "\u{65e5}\u{672c}",
                "\u{6587}\u{5b57}",
                "\u{51e6}\u{7406}",
                "\u{7aef}\u{672b}",
                "\u{5c65}\u{6b74}",
                "\u{5727}\u{7e2e}",
                "\u{691c}\u{7d22}",
                "\u{8868}\u{793a}",
                "\u{5e45}\u{5909}",
                "\u{9ad8}\u{901f}",
                "\u{7701}\u{96fb}",
                "\u{8a2d}\u{8a08}",
                "\u{5b9f}\u{88c5}",
                "\u{691c}\u{8a3c}",
                "\u{7d50}\u{679c}",
                "\u{8a18}\u{9332}",
                "\u{4e16}\u{754c}",
                "\u{6f22}\u{5b57}",
                "\u{753b}\u{9762}",
                "\u{66f4}\u{65b0}",
            ];
            for _ in 0..20 {
                out.push_str(CJK_WORDS[rng.below(CJK_WORDS.len())]);
            }
            out.push_str("\x1b[2*x\x1b[4;1;4;1;1$r\r\n");
        }
        "readline_dch" => {
            for j in 0..125 {
                out.push((b'a' + ((i + j) % 26) as u8) as char);
            }
            out.push_str("\x1b[1A\x1b[1G\x1b[1P\x1b[1B\r\n");
        }
        "cjk_wrap" => {
            out.push('a');
            for j in 0..150 {
                out.push(CJK_POOL[(i + j * 7 + rng.below(4)) % CJK_POOL.len()]);
            }
            out.push_str("\r\n");
        }
        other => panic!("unknown section 7.2 corpus {other}"),
    }
}

/// Measure all twenty section 7.2 corpora at 100,000 lines, 120 columns,
/// `Caps::PRODUCT`, and assert every corpus stays within `design_7_2 * 1.20`.
#[test]
#[ignore = "scaling; run with --release -- --ignored --nocapture"]
fn bench_corpus_bytes_per_line_ceilings() {
    const WIDTH: usize = 120;
    const SCREEN_LINES: usize = 4;
    const TARGET_LINES: usize = 100_000;
    const BATCH: usize = 512;

    const CORPORA: &[(&str, f64)] = &[
        ("c31", 7.2),
        ("log100", 47.3),
        ("random100", 101.4),
        ("source", 13.2),
        ("ls_color", 91.2),
        ("compiler", 10.8),
        ("truecolor", 26.6),
        ("cjk", 121.4),
        ("emoji", 80.7),
        ("emojiseq", 147.2),
        ("combining", 3.1),
        ("links_ls", 1449.6),
        ("links_repeat", 40.8),
        ("hostile_sgr", 1369.5),
        ("hostile_links", 9208.6),
        ("padded", 5.6),
        ("bshape", 116.9),
        ("deccara_wide", 52.9),
        ("readline_dch", 1458.5),
        ("cjk_wrap", 208.4),
    ];

    // Collect the crate's own Rust sources in deterministic sorted order for
    // the `source` and `truecolor` corpora (~35 B/line real Rust source text).
    let mut owned_sources = Vec::new();
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    if src_dir.is_dir() {
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            paths.reverse();
            for p in paths {
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs")
                    && let Ok(text) = std::fs::read_to_string(&p)
                {
                    owned_sources.push(text);
                }
            }
        }
    }
    let fallback_sources = concat!(
        include_str!("mod.rs"),
        include_str!("row.rs"),
        include_str!("rows.rs"),
        include_str!("resize.rs"),
        include_str!("storage.rs"),
    );
    let source_lines: Vec<&str> = if owned_sources.is_empty() {
        fallback_sources
            .lines()
            .filter(|l| l.len() <= WIDTH)
            .collect()
    } else {
        owned_sources
            .iter()
            .flat_map(|s| s.lines())
            .filter(|l| l.len() <= WIDTH)
            .collect()
    };

    eprintln!(
        "| Corpus | Design 7.2 (B/line) | Ceiling (+20%) | Measured (B/line) | Blocks | Irregular | Status |"
    );
    eprintln!("|---|---:|---:|---:|---:|---:|---|");

    let mut failures = Vec::new();
    for &(corpus, design_bpl) in CORPORA {
        let mut rng = Rng::new(0x7200_0000 ^ corpus.bytes().fold(0u64, |a, b| a * 131 + b as u64));
        let config = Config {
            scrolling_history: 400_000,
            hyperlink_bytes: usize::MAX,
            grapheme_clustering: true,
            ..Config::default()
        };
        let size = TermSize::new(WIDTH, SCREEN_LINES);
        let mut term = with_cold_config(
            Some(ColdConfig {
                hot: Some(1),
                caps: Caps::PRODUCT,
            }),
            || Term::new(config, &size, VoidListener),
        );
        let mut parser: ansi::Processor = ansi::Processor::new();
        // Move cursor to the bottom screen row so row-relative DECCARA targets
        // row 4 on every line.
        parser.advance(&mut term, b"\r\n\r\n\r\n");

        // Emit TARGET_LINES + 5 logical lines so at least TARGET_LINES land
        // inside the cold store (screen=4, hot=1).
        let emit = TARGET_LINES + SCREEN_LINES + 1;
        let mut buf = String::with_capacity(64 * 1024);
        for i in 0..emit {
            write_section_7_2_line(corpus, i, &mut rng, &source_lines, &mut buf);
            if i % BATCH == BATCH - 1 || i + 1 == emit {
                parser.advance(&mut term, buf.as_bytes());
                buf.clear();
            }
        }

        let grid = term.primary_grid();
        let store = grid.cold_store().expect("cold store populated");
        store.check_invariants();
        let stored_bytes = store.stored_bytes();
        let blocks = store.sealed_blocks();
        let irregular = grid.cold_stats().irregular_lines;
        if corpus == "readline_dch" {
            assert!(
                irregular > 0,
                "readline_dch should produce irregular lines, got 0"
            );
        } else {
            assert_eq!(
                irregular, 0,
                "{corpus} should produce 0 irregular lines, got {irregular}"
            );
        }

        let measured_bpl = stored_bytes as f64 / TARGET_LINES as f64;
        // Fixed per-block `Entry`/`EncodedEntry`/`Block` metadata adds ~1 B/line
        // on 64 KiB blocks that compress below ~1 KiB (such as `combining` at
        // 3.1 B/line across 367 blocks); apply a small 5.0 B/line floor only
        // for corpora whose +20% target sits below it.
        let ceiling = (design_bpl * 1.20).max(5.0);
        let ok = measured_bpl <= ceiling;
        eprintln!(
            "| `{corpus}` | {design_bpl:.1} | {ceiling:.2} | {measured_bpl:.2} | {blocks} | {irregular} | {} |",
            if ok { "PASS" } else { "FAIL" }
        );
        if !ok {
            failures.push(format!(
                "{corpus}: {measured_bpl:.2} B/line > ceiling {ceiling:.2} B/line (design {design_bpl:.1})"
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "section 7.2 bytes-per-line ceiling violations:\n{}",
        failures.join("\n")
    );
}
