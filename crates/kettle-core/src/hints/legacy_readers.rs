//! The hint readers as they were before they read rows through the grid's
//! row visits, and tests that the current ones give the same answers on
//! varied terminals.

use super::*;
use crate::grid_text::legacy_readers::{legacy_logical_line_into, legacy_soft_wraps};
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

fn legacy_detect_rows(grid: &Grid<Cell>, lines: &[i32], cols: usize) -> Vec<HintSpan> {
    let mut out = Vec::new();
    legacy_detect_logical_lines(grid, lines, cols, |mut span, cells| {
        // Refused links have no clickable entry. Check the grid on every
        // covered row before keeping only the first row for label placement.
        if cells.chunk_by(|a, b| a.0 == b.0).any(|row_cells| {
            let (row, start) = row_cells[0];
            let (_, end) = row_cells[row_cells.len() - 1];
            let line = lines[row];
            (start..=legacy_through_spacer(grid, line, end, cols)).any(|col| {
                grid[Point::new(Line(line), Column(col))]
                    .hyperlink()
                    .as_ref()
                    .is_some_and(crate::links::osc8_target_is_refused)
            })
        }) {
            return;
        }
        let (row, start) = cells[0];
        let end = cells
            .iter()
            .rev()
            .find(|(r, _)| *r == row)
            .map_or(start, |&(_, col)| col);
        span.row = row;
        span.start = start;
        span.end = legacy_through_spacer(grid, lines[row], end, cols);
        out.push(span);
    });
    out.sort_by(|a, b| a.row.cmp(&b.row).then(a.start.cmp(&b.start)));
    out
}

fn legacy_detect_logical_lines(
    grid: &Grid<Cell>,
    lines: &[i32],
    cols: usize,
    mut found: impl FnMut(HintSpan, &[(usize, usize)]),
) {
    let mut text = String::new();
    let mut pos_of_byte = Vec::new();
    let mut col_of_byte = Vec::new();
    let mut spans = Vec::new();
    let mut first = 0;
    while first < lines.len() {
        let read = legacy_logical_line_into(grid, lines, first, cols, &mut text, &mut pos_of_byte);
        // Detect over the joined text with byte offsets standing in for
        // columns; `found` maps each span back to rows and columns.
        col_of_byte.clear();
        col_of_byte.extend(0..=text.len());
        spans.clear();
        detect_line(
            first,
            &text,
            &col_of_byte,
            (read.cut_before, read.cut_after),
            &mut spans,
        );
        for span in spans.drain(..) {
            let cells = &pos_of_byte[span.start..=span.end];
            found(span, cells);
        }
        first = read.next;
    }
}

fn legacy_through_spacer(grid: &Grid<Cell>, line: i32, col: usize, cols: usize) -> usize {
    let wide = col + 1 < cols
        && grid[Point::new(Line(line), Column(col))]
            .flags
            .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR);
    col + usize::from(wide)
}

fn legacy_selection_at(grid: &Grid<Cell>, line: i32, col: usize) -> Option<(Point, Point)> {
    use crate::grid_text::MAX_LOGICAL_ROWS;
    let cols = grid.columns();
    let top = -(grid.history_size() as i32);
    let bottom = grid.screen_lines() as i32 - 1;
    if !(top..=bottom).contains(&line) {
        return None;
    }
    let wraps_into_next = |line: i32| legacy_soft_wraps(grid, line, cols);
    let rows = |first: i32, last: i32| (last - first) as usize + 1;
    // Half the rows above the click, the rest below, then any rows the line
    // did not use below go above.
    let (mut first, mut last) = (line, line);
    while first > top && rows(first, last) <= MAX_LOGICAL_ROWS / 2 && wraps_into_next(first - 1) {
        first -= 1;
    }
    while last < bottom && rows(first, last) < MAX_LOGICAL_ROWS && wraps_into_next(last) {
        last += 1;
    }
    while first > top && rows(first, last) < MAX_LOGICAL_ROWS && wraps_into_next(first - 1) {
        first -= 1;
    }
    let lines: Vec<i32> = (first..=last).collect();
    let clicked = Point::new(Line(line), Column(col));
    let mut token = None;
    legacy_detect_logical_lines(grid, &lines, cols, |_, cells| {
        let (start_row, start_col) = cells[0];
        let (end_row, end_col) = cells[cells.len() - 1];
        let start = Point::new(Line(lines[start_row]), Column(start_col));
        let end_col = legacy_through_spacer(grid, lines[end_row], end_col, cols);
        let end = Point::new(Line(lines[end_row]), Column(end_col));
        if token.is_none() && start <= clicked && clicked <= end {
            token = Some((start, end));
        }
    });
    token
}

#[test]
fn hint_readers_match_legacy() {
    // The direct-row oracle indexes every history row, cold ones included.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    // Tokens found across a wrap, so a generator that stops wrapping them
    // fails.
    let mut wrapped_tokens = 0;
    for seed in 0..600 {
        let mut rng = Rng::new(seed);
        let term = varied_term(&mut rng, 30);
        let grid = term.grid();
        let top = grid.topmost_line().0;
        let bottom = grid.bottommost_line().0;
        let columns = grid.columns();

        // Every cell of small grids, 400 of larger ones.
        let rows = (bottom - top + 1) as usize;
        let points: Vec<(i32, usize)> = if rows * columns <= 400 {
            (top..=bottom)
                .flat_map(|line| (0..columns).map(move |column| (line, column)))
                .collect()
        } else {
            (0..400)
                .map(|_| (top + rng.below(rows) as i32, rng.below(columns)))
                .collect()
        };
        for &(line, column) in &points {
            let token = selection_at(grid, line, column);
            assert_eq!(
                token,
                legacy_selection_at(grid, line, column),
                "seed {seed}: token at {line}:{column}"
            );
            wrapped_tokens += usize::from(token.is_some_and(|(start, end)| start.line < end.line));
        }
        for line in [top - 1, bottom + 1] {
            assert_eq!(selection_at(grid, line, 0), None);
        }

        let offset = grid.display_offset() as i32;
        let viewport: Vec<i32> = (0..grid.screen_lines() as i32)
            .map(|row| row - offset)
            .collect();
        let all: Vec<i32> = (top..=bottom).collect();
        let some: Vec<i32> = all.iter().copied().filter(|_| rng.below(3) > 0).collect();
        for lines in [&viewport, &all, &some] {
            for cols in [columns, columns - 1, 1] {
                assert_eq!(
                    detect_rows(grid, lines, cols),
                    legacy_detect_rows(grid, lines, cols),
                    "seed {seed}: hints on {} rows, {cols} columns",
                    lines.len()
                );
            }
        }
    }
    assert!(
        wrapped_tokens >= 3_000,
        "{wrapped_tokens} tokens across a wrap"
    );
}

/// Times each converted hint reader against its old version, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn hint_reader_timings() {
    use std::hint::black_box;

    let term = timing_term(100_000);
    let grid = term.grid();
    // A word in the middle of a wrapped line deep in history.
    let line = (grid.topmost_line().0..0)
        .find(|&line| grid.row_end(alacritty_terminal::index::Line(line)).wraps)
        .unwrap()
        + 1;
    report(
        "selection_at in a wrapped line (x1k)",
        median_times(
            || {
                for _ in 0..1_000 {
                    black_box(selection_at(grid, black_box(line), 20));
                }
            },
            || {
                for _ in 0..1_000 {
                    black_box(legacy_selection_at(grid, black_box(line), 20));
                }
            },
        ),
    );
    let viewport: Vec<i32> = (0..50).collect();
    report(
        "quick select over the screen (x100)",
        median_times(
            || {
                for _ in 0..100 {
                    black_box(detect_rows(grid, &viewport, 200));
                }
            },
            || {
                for _ in 0..100 {
                    black_box(legacy_detect_rows(grid, &viewport, 200));
                }
            },
        ),
    );
}
