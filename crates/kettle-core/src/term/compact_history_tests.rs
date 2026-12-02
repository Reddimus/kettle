//! Scrollback rows are stored without their blank ends: the newest as
//! compact rows in the grid's ring, older ones encoded in its cold store.
//! These tests drive a pane's output pipeline and check that what a pane
//! reads from history, and the line count the byte budget allows, are what
//! full-width rows give, and that reading history does not store its rows
//! at full width again. They reach history rows through the grid's row calls,
//! which read cold rows without keeping them.

use super::fuzzing::SyncGraphicsHarness;
use super::*;
use alacritty_terminal::grid::{Grid, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};

fn harness(columns: usize, rows: usize, history: usize) -> SyncGraphicsHarness {
    let config = TermConfig {
        scrolling_history: history,
        ..TermConfig::default()
    };
    SyncGraphicsHarness::sized(columns, rows, config, false)
}

fn locked(pane: &SyncGraphicsHarness) -> std::sync::MutexGuard<'_, Term<EventProxy>> {
    pane.term.lock().unwrap()
}

fn seq(from: usize, to: usize) -> Vec<u8> {
    (from..=to)
        .flat_map(|i| format!("{i}\r\n").into_bytes())
        .collect()
}

/// History rows that store fewer cells than they have: the ring's compact
/// rows, and every cold row, which the store keeps encoded.
fn compact_rows(grid: &Grid<Cell>) -> usize {
    let cold = grid.cold_store().map_or(0, |store| store.rows() as usize);
    let hot = (grid.ring_top_line().0..0)
        .filter(|&line| grid.with_row(Line(line), |row| row.capacity() < row.len()))
        .count();
    cold + hot
}

/// Cells' worth of memory history holds: the ring's rows as allocated, and
/// the cold store's bytes.
fn history_cells(grid: &Grid<Cell>) -> usize {
    let cold = grid.cold_store().map_or(0, |store| {
        store.stored_bytes().div_ceil(std::mem::size_of::<Cell>())
    });
    let hot: usize = (grid.ring_top_line().0..0)
        .map(|line| grid.with_row(Line(line), |row| row.capacity()))
        .sum();
    cold + hot
}

fn row_text(grid: &Grid<Cell>, line: i32) -> String {
    grid.with_row(Line(line), |row| {
        (0..grid.columns())
            .map(|col| row[Column(col)].c)
            .collect::<String>()
            .trim_end()
            .to_owned()
    })
}

/// Search, selection copy, session snapshots, links, rendering a scrolled
/// view, height-only resizes and the alternate screen all read history
/// without storing its rows at full width again, and see the text they hold.
#[test]
fn pane_reads_keep_history_compact() {
    let mut pane = harness(190, 40, 10_000);
    pane.feed(&seq(1, 20_000));
    pane.feed(b"see https://example.com/page here\r\n\x1b[41mred\x1b[K\x1b[0m\r\n");
    pane.feed(&seq(1, 50));

    let mut term = locked(&pane);
    let grid = term.grid();
    assert_eq!(grid.history_size(), 10_000);
    let compact = compact_rows(grid);
    assert_eq!(compact, 10_000 - 1, "every row but the red one is compact");
    let allocated = history_cells(grid);
    assert!(
        allocated < 10_000 * 20,
        "history allocates {allocated} cells"
    );
    assert_eq!(row_text(grid, grid.topmost_line().0), "10014");

    let matches = crate::search::search(&term, "19937");
    assert_eq!(matches.len(), 1);
    assert_eq!(row_text(term.grid(), matches[0].start.line), "19937");
    assert_eq!(matches[0].start.column, 0);

    let mut budget = usize::MAX;
    let restored = crate::restore::snapshot(&term, 100, &mut budget);
    assert!(restored.iter().any(|(text, ..)| text.contains("19999")));
    assert!(restored.iter().any(|(text, ..)| text.contains("red")));

    let link_line = (term.grid().topmost_line().0..0)
        .find(|&line| row_text(term.grid(), line).starts_with("see "))
        .expect("the link row is in history");
    let mut selection = Selection::new(
        SelectionType::Simple,
        Point::new(Line(link_line - 2), Column(0)),
        Side::Left,
    );
    selection.update(Point::new(Line(link_line), Column(189)), Side::Right);
    term.selection = Some(selection);
    assert_eq!(
        term.selection_to_string().as_deref(),
        Some("19999\n20000\nsee https://example.com/page here")
    );
    term.selection = None;

    // Scroll the link row to the top of the view, as the renderer and the
    // link scan see it.
    term.scroll_display(Scroll::Delta(-link_line));
    let links = crate::links::links(&term);
    assert!(
        links
            .iter()
            .any(|link| link.row == 0 && link.uri == "https://example.com/page"),
        "the link in history is found"
    );
    let first: String = term
        .renderable_content()
        .display_iter
        .take(4)
        .map(|cell| cell.c)
        .collect();
    assert_eq!(first, "see ");
    term.scroll_display(Scroll::Bottom);
    assert_eq!(
        compact_rows(term.grid()),
        compact,
        "reads stored rows in full"
    );
    drop(term);

    // Shrinking pushes ten rows into history, evicting the ten oldest;
    // growing pulls fifteen back onto the screen.
    pane.resize(190, 30, 10_000);
    pane.resize(190, 45, 10_000);
    pane.feed(b"\x1b[?1049halternate\r\n\r\n\x1b[?1049l");
    let term = locked(&pane);
    let grid = term.grid();
    assert_eq!(grid.history_size(), 10_000 - 15);
    assert_eq!(
        compact_rows(grid),
        10_000 - 15 - 1,
        "resizes keep history compact"
    );
    assert_eq!(row_text(grid, grid.topmost_line().0), "10024");
    for line in 0..grid.screen_lines() as i32 {
        assert_eq!(grid[Line(line)].capacity(), 190, "screen row {line}");
    }
}

/// The byte budget still counts every history row at full width, so it
/// keeps the same number of lines, which now use far less than the budget.
#[test]
fn scrollback_bytes_keeps_its_line_count() {
    let budget = 1_000_000;
    let lines = effective_scrollback_lines(10_000, budget, 190, 40);
    assert_eq!(lines, 176, "the per-line estimate is the full row width");

    let mut pane = harness(190, 40, lines);
    pane.feed(&seq(1, 5_000));
    let term = locked(&pane);
    let grid = term.grid();
    assert_eq!(grid.history_size(), 176);
    assert_eq!(compact_rows(grid), 176);
    let history_bytes = history_cells(grid) * std::mem::size_of::<Cell>();
    assert!(
        history_bytes * 20 < budget,
        "history holds {history_bytes} bytes of cells"
    );
}

/// A session snapshot of rows in history matches one of the same rows on
/// screen, styled ends and wide characters included.
#[test]
fn session_snapshot_of_compact_rows_matches_screen_rows() {
    let content = concat!(
        "plain text\r\n",
        "\x1b[1;31mbold red\x1b[0m tail\r\n",
        "\x1b[44mblue end\x1b[K\x1b[0m\r\n",
        "wide \u{754c}\u{754c} x\r\n",
        "\x1b]8;id=r;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n",
        "  indented  \r\n",
        "\r\n",
        "last\r\n",
    );
    let mut history = harness(60, 3, 100);
    history.feed(content.as_bytes());
    let mut screen = harness(60, 20, 100);
    screen.feed(content.as_bytes());

    let history_term = locked(&history);
    let screen_term = locked(&screen);
    assert_eq!(history_term.grid().history_size(), 6);
    assert_eq!(screen_term.grid().history_size(), 0);
    assert_eq!(compact_rows(history_term.grid()), 5, "all but the blue row");

    let (mut history_budget, mut screen_budget) = (usize::MAX, usize::MAX);
    let from_history = crate::restore::snapshot(&history_term, 100, &mut history_budget);
    let from_screen = crate::restore::snapshot(&screen_term, 100, &mut screen_budget);
    assert_eq!(from_history.len(), 9);
    assert_eq!(from_history, from_screen);
}

/// Exact filler payload matching the 100-character scaling workload: one needle
/// line on the oldest history row followed by `history_lines + screen_rows - 2`
/// filler lines so `grid.history_size() == history_lines` and `topmost_line()`
/// holds the needle.
fn scaling_payload(history_lines: usize, screen_rows: usize) -> Vec<u8> {
    const ALPHA: &str = "abcdefghijklmnoprstuvwxyz0123456789 -";
    let pattern: String = ALPHA.repeat(12);
    let total_lines = history_lines + screen_rows - 1;
    let mut out = String::with_capacity(total_lines * 102);
    out.push_str("Qq");
    for _ in 0..98 {
        out.push('=');
    }
    out.push_str("\r\n");
    let mut head = [0u8; 10];
    for i in 1..total_lines {
        let mut n = i;
        for slot in (0..9).rev() {
            head[slot] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        head[9] = b' ';
        out.push_str(std::str::from_utf8(&head).unwrap());
        let k = i % 97;
        out.push_str(&pattern[k..k + 90]);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// Total bytes held for scrollback history: cold store bytes plus hot-ring rows.
fn history_memory_bytes(grid: &Grid<Cell>) -> (usize, usize) {
    let cold = grid.cold_store().map_or(0, |store| store.stored_bytes());
    let hot: usize = (grid.ring_top_line().0..0)
        .map(|line| {
            grid.with_row(Line(line), |row| {
                std::mem::size_of::<alacritty_terminal::grid::Row<Cell>>()
                    + row.capacity() * std::mem::size_of::<Cell>()
            })
        })
        .sum();
    (cold, hot)
}

fn growth_exponent(y1: f64, y2: f64, n1: f64, n2: f64) -> f64 {
    (y2 / y1).ln() / (n2 / n1).ln()
}

/// Print time, history memory (`ColdStore::stored_bytes` + hot ring), and
/// full-history search time at 10k, 100k, and 1M lines: each metric must scale
/// with growth exponent under 1.1.
#[test]
#[ignore = "scaling; run with --release -- --ignored --nocapture"]
fn scrollback_scaling_10k_100k_1m() {
    use std::time::Instant;

    const COLS: usize = 120;
    const ROWS: usize = 24;
    const SIZES: [usize; 3] = [10_000, 100_000, 1_000_000];
    const TRIALS: usize = 3;

    // Warm up allocator, parser, cold encoder, and regex engine before timing.
    {
        let warm = scaling_payload(10_000, ROWS);
        let mut pane = harness(COLS, ROWS, 10_064);
        for chunk in warm.chunks(64 * 1024) {
            pane.feed(chunk);
        }
        let term = locked(&pane);
        let found = crate::search::search(&term, "Qq====");
        assert_eq!(found.len(), 1);
    }

    struct PointSample {
        lines: usize,
        print_ms: f64,
        cold_bytes: usize,
        hot_bytes: usize,
        total_bytes: usize,
        search_ms: f64,
    }

    let mut samples = Vec::with_capacity(SIZES.len());
    for &n in &SIZES {
        let payload = scaling_payload(n, ROWS);
        let mut print_samples = Vec::with_capacity(TRIALS);
        let mut search_samples = Vec::with_capacity(TRIALS);
        let mut cold_bytes = 0usize;
        let mut hot_bytes = 0usize;

        for _ in 0..TRIALS {
            let mut pane = harness(COLS, ROWS, n + 64);
            let t0 = Instant::now();
            for chunk in payload.chunks(64 * 1024) {
                pane.feed(chunk);
            }
            print_samples.push(t0.elapsed().as_secs_f64() * 1000.0);

            let term = locked(&pane);
            let grid = term.grid();
            assert_eq!(grid.history_size(), n);
            let (cold, hot) = history_memory_bytes(grid);
            cold_bytes = cold;
            hot_bytes = hot;

            let t1 = Instant::now();
            let matches = crate::search::search(&term, "Qq====");
            search_samples.push(t1.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(matches.len(), 1, "needle match count at {n} lines");
            assert_eq!(matches[0].start.line, grid.topmost_line().0);
            assert_eq!(matches[0].start.column, 0);
        }

        print_samples.sort_by(f64::total_cmp);
        search_samples.sort_by(f64::total_cmp);
        samples.push(PointSample {
            lines: n,
            print_ms: print_samples[TRIALS / 2],
            cold_bytes,
            hot_bytes,
            total_bytes: cold_bytes + hot_bytes,
            search_ms: search_samples[TRIALS / 2],
        });
    }

    eprintln!(
        "| Lines | Print (ms) | Cold bytes | Hot bytes | Total history (bytes) | B/line (cold) | Search (ms) |"
    );
    eprintln!("|---:|---:|---:|---:|---:|---:|---:|");
    for s in &samples {
        eprintln!(
            "| {} | {:.2} | {} | {} | {} | {:.2} | {:.2} |",
            s.lines,
            s.print_ms,
            s.cold_bytes,
            s.hot_bytes,
            s.total_bytes,
            s.cold_bytes as f64 / s.lines as f64,
            s.search_ms
        );
    }

    let (s10k, s100k, s1m) = (&samples[0], &samples[1], &samples[2]);
    let print_exp_all = growth_exponent(s10k.print_ms, s1m.print_ms, 10_000.0, 1_000_000.0);
    let print_exp_hi = growth_exponent(s100k.print_ms, s1m.print_ms, 100_000.0, 1_000_000.0);
    let mem_exp_all = growth_exponent(
        s10k.total_bytes as f64,
        s1m.total_bytes as f64,
        10_000.0,
        1_000_000.0,
    );
    let mem_exp_hi = growth_exponent(
        s100k.total_bytes as f64,
        s1m.total_bytes as f64,
        100_000.0,
        1_000_000.0,
    );
    let search_exp_all = growth_exponent(s10k.search_ms, s1m.search_ms, 10_000.0, 1_000_000.0);
    let search_exp_hi = growth_exponent(s100k.search_ms, s1m.search_ms, 100_000.0, 1_000_000.0);

    eprintln!(
        "exponents (10k->1M / 100k->1M): print={print_exp_all:.3}/{print_exp_hi:.3}, \
         memory={mem_exp_all:.3}/{mem_exp_hi:.3}, search={search_exp_all:.3}/{search_exp_hi:.3}"
    );

    assert!(
        print_exp_all < 1.1 && print_exp_hi < 1.1,
        "print growth exponent >= 1.1 (10k->1M={print_exp_all:.3}, 100k->1M={print_exp_hi:.3})"
    );
    assert!(
        mem_exp_all < 1.1 && mem_exp_hi < 1.1,
        "memory growth exponent >= 1.1 (10k->1M={mem_exp_all:.3}, 100k->1M={mem_exp_hi:.3})"
    );
    assert!(
        search_exp_all < 1.1 && search_exp_hi < 1.1,
        "search growth exponent >= 1.1 (10k->1M={search_exp_all:.3}, 100k->1M={search_exp_hi:.3})"
    );
}
