//! The text readers as they were before they read rows through the grid's
//! row visits (`grid/rows.rs` in the engine), and tests that the current
//! ones give the same answers on varied terminals.

use alacritty_terminal::index::Point;

use super::*;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

pub(crate) fn legacy_new_output(
    grid: &Grid<Cell>,
    seen: Option<OutputCursor>,
    input: Option<u64>,
) -> (OutputCursor, NewOutput) {
    let origin = grid.history_origin();
    let history = grid.history_size() as u64;
    let cursor = grid.cursor.point;
    let now = OutputCursor {
        row: origin + history + cursor.line.0.max(0) as u64,
        column: cursor.column.0,
    };
    let Some(seen) = seen.filter(|seen| seen.row < now.row) else {
        return (now, NewOutput::Lines(Vec::new()));
    };
    let first = seen
        .row
        .max(origin)
        .max(input.map_or(0, |row| row.saturating_add(1)));
    if first >= now.row {
        return (now, NewOutput::Lines(Vec::new()));
    }
    if now.row - first > OUTPUT_READ_ROWS {
        return (now, NewOutput::Many(now.row - first));
    }
    let (mut text, mut columns, mut lines) = (String::new(), Vec::new(), Vec::new());
    for row in first..now.row {
        let line = (row - origin) as i64 - history as i64;
        legacy_row_text_into(grid, line as i32, grid.columns(), &mut text, &mut columns);
        let from = if row == seen.row { seen.column } else { 0 };
        let start = columns
            .iter()
            .position(|&c| c >= from)
            .unwrap_or(text.len());
        let piece = text[start..].trim();
        if !piece.is_empty() {
            lines.push(piece.to_string());
        }
    }
    (now, NewOutput::Lines(lines))
}

pub(crate) fn legacy_row_text_into(
    grid: &Grid<Cell>,
    line: i32,
    cols: usize,
    text: &mut String,
    col_of_byte: &mut Vec<usize>,
) {
    text.clear();
    col_of_byte.clear();
    legacy_append_row(grid, line, cols, text, &mut |c| col_of_byte.push(c));
}

pub(crate) fn legacy_append_row(
    grid: &Grid<Cell>,
    line: i32,
    cols: usize,
    text: &mut String,
    byte_from: &mut impl FnMut(usize),
) {
    for c in 0..cols {
        let cell = &grid[Point::new(Line(line), Column(c))];
        if is_spacer(cell.flags) {
            continue;
        }
        let (ch, marks) =
            crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
        for _ in 0..ch.len_utf8() {
            byte_from(c);
        }
        text.push(ch);
        for &mark in marks {
            for _ in 0..mark.len_utf8() {
                byte_from(c);
            }
            text.push(mark);
        }
    }
}

pub(crate) fn legacy_soft_wraps(grid: &Grid<Cell>, line: i32, cols: usize) -> bool {
    let top = -(grid.history_size() as i32);
    let bottom = grid.screen_lines() as i32 - 1;
    cols > 0
        && (top..=bottom).contains(&line)
        && grid[Point::new(Line(line), Column(cols - 1))]
            .flags
            .contains(Flags::WRAPLINE)
}

pub(crate) fn legacy_logical_line_into(
    grid: &Grid<Cell>,
    lines: &[i32],
    first: usize,
    cols: usize,
    text: &mut String,
    pos_of_byte: &mut Vec<(usize, usize)>,
) -> LogicalLine {
    text.clear();
    pos_of_byte.clear();
    let cut_before = lines
        .get(first)
        .is_some_and(|&line| legacy_soft_wraps(grid, line - 1, cols));
    let mut index = first;
    let mut wrapped = false;
    while index < lines.len() {
        let line = lines[index];
        let row = index;
        legacy_append_row(grid, line, cols, text, &mut |c| pos_of_byte.push((row, c)));
        index += 1;
        wrapped = legacy_soft_wraps(grid, line, cols);
        let next_is_below = lines.get(index) == Some(&(line + 1));
        if !wrapped || !next_is_below || index - first >= MAX_LOGICAL_ROWS {
            break;
        }
    }
    LogicalLine {
        next: index,
        cut_before,
        cut_after: wrapped,
    }
}

pub(crate) fn legacy_append_row_text(grid: &Grid<Cell>, line: i32, cols: usize, out: &mut String) {
    legacy_append_row(grid, line, cols, out, &mut |_| {});
}

pub(crate) fn legacy_accessible_viewport_text(grid: &Grid<Cell>, cursor_visible: bool) -> String {
    let cols = grid.columns();
    let rows = grid.screen_lines() as i32;
    let offset = grid.display_offset() as i32;
    let cursor = grid.cursor.point;
    let cursor_row =
        Some(cursor.line.0 + offset).filter(|row| cursor_visible && (0..rows).contains(row));
    let mut text = String::with_capacity(rows.max(0) as usize * (cols + 1));
    let mut columns = Vec::with_capacity(cols);
    // Bytes through the last row that has anything to read.
    let mut kept = 0;
    for row in 0..rows {
        if row > 0 {
            text.push('\n');
        }
        let start = text.len();
        columns.clear();
        legacy_append_row(grid, row - offset, cols, &mut text, &mut |c| {
            columns.push(c)
        });
        let trimmed = start + text[start..].trim_end().len();
        let before_cursor = if cursor_row == Some(row) {
            start
                + columns
                    .iter()
                    .position(|&column| column >= cursor.column.0)
                    .unwrap_or(columns.len())
        } else {
            start
        };
        text.truncate(trimmed.max(before_cursor));
        if text.len() > start {
            kept = text.len();
        }
    }
    text.truncate(kept);
    text
}

pub(crate) fn legacy_rows_text_bounded(
    grid: &Grid<Cell>,
    first: i32,
    end: i32,
    cap: usize,
) -> (String, bool) {
    let mut out = String::with_capacity(cap);
    for row in first..end {
        if row != first {
            if out.len() == cap {
                // The newline does not fit. Rows that trim to nothing would
                // have added only newlines, which are not text left out.
                return (out, (row..end).any(|row| legacy_row_keeps_text(grid, row)));
            }
            out.push('\n');
        }
        let mut trimmed_end = out.len();
        let mut overflow = false;
        for column in 0..grid.columns() {
            let cell = &grid[Point::new(Line(row), Column(column))];
            if is_spacer(cell.flags) {
                continue;
            }
            let (base, marks) =
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
            for ch in std::iter::once(base).chain(marks.iter().copied()) {
                if !overflow && ch.len_utf8() <= cap - out.len() {
                    out.push(ch);
                    if !ch.is_whitespace() {
                        trimmed_end = out.len();
                    }
                } else if !ch.is_whitespace() {
                    out.truncate(trimmed_end);
                    return (out, true);
                } else {
                    // Whitespace beyond the cap can still be trimmed at row end.
                    overflow = true;
                }
            }
        }
        out.truncate(trimmed_end);
    }
    (out, false)
}

pub(crate) fn legacy_row_keeps_text(grid: &Grid<Cell>, row: i32) -> bool {
    (0..grid.columns()).any(|column| {
        let cell = &grid[Point::new(Line(row), Column(column))];
        if is_spacer(cell.flags) {
            return false;
        }
        let (base, marks) =
            crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
        !base.is_whitespace() || marks.iter().any(|mark| !mark.is_whitespace())
    })
}

/// Rows of history the terminals of [`text_readers_match_legacy`] hold
/// together at least, so a generator that stops filling history fails.
const HISTORY_ROWS: usize = 60_000;

#[test]
fn text_readers_match_legacy() {
    // The direct-row oracle indexes every history row, cold ones included.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    let mut history_rows = 0;
    for seed in 0..1_000 {
        let mut rng = Rng::new(seed);
        let term = varied_term(&mut rng, 30);
        let grid = term.grid();
        history_rows += grid.history_size();
        let top = grid.topmost_line().0;
        let bottom = grid.bottommost_line().0;
        let columns = grid.columns();
        let widths = [columns, columns - 1, 1];

        let (mut text, mut map) = (String::new(), Vec::new());
        let (mut old_text, mut old_map) = (String::new(), Vec::new());
        for line in top..=bottom {
            for cols in widths {
                row_text_into(grid, line, cols, &mut text, &mut map);
                legacy_row_text_into(grid, line, cols, &mut old_text, &mut old_map);
                assert_eq!(
                    (&text, &map),
                    (&old_text, &old_map),
                    "seed {seed}: row {line} of {cols}"
                );
                text.clear();
                old_text.clear();
                append_row_text(grid, line, cols, &mut text);
                legacy_append_row_text(grid, line, cols, &mut old_text);
                assert_eq!(text, old_text, "seed {seed}: row text {line} of {cols}");
            }
        }
        for line in top - 2..=bottom + 2 {
            for cols in [0, 1, columns - 1, columns] {
                assert_eq!(
                    soft_wraps(grid, line, cols),
                    legacy_soft_wraps(grid, line, cols),
                    "seed {seed}: soft wrap {line} of {cols}"
                );
            }
        }

        // Logical lines over the viewport, the whole grid and some rows.
        let offset = grid.display_offset() as i32;
        let viewport: Vec<i32> = (0..grid.screen_lines() as i32)
            .map(|row| row - offset)
            .collect();
        let all: Vec<i32> = (top..=bottom).collect();
        let some: Vec<i32> = all.iter().copied().filter(|_| rng.below(3) > 0).collect();
        let (mut pos, mut old_pos) = (Vec::new(), Vec::new());
        for lines in [&viewport, &all, &some] {
            for cols in widths {
                for first in 0..lines.len() {
                    let read = logical_line_into(grid, lines, first, cols, &mut text, &mut pos);
                    let old = legacy_logical_line_into(
                        grid,
                        lines,
                        first,
                        cols,
                        &mut old_text,
                        &mut old_pos,
                    );
                    assert_eq!(
                        (read, &text, &pos),
                        (old, &old_text, &old_pos),
                        "seed {seed}: logical line from {first} of {} rows, {cols} columns",
                        lines.len()
                    );
                }
            }
        }

        for visible in [true, false] {
            assert_eq!(
                accessible_viewport_text(grid, visible),
                legacy_accessible_viewport_text(grid, visible),
                "seed {seed}: accessible text, cursor shown {visible}"
            );
        }

        let rows = (bottom - top + 1) as usize;
        let mut spans = vec![(top, bottom + 1)];
        for _ in 0..6 {
            let first = top + rng.below(rows) as i32;
            spans.push((
                first,
                first + rng.below((bottom + 2 - first) as usize) as i32,
            ));
        }
        for (first, end) in spans {
            for cap in [0, 1, 2, 5, 17, 64, 300, 1 << 20] {
                assert_eq!(
                    rows_text_bounded(grid, first, end, cap),
                    legacy_rows_text_bounded(grid, first, end, cap),
                    "seed {seed}: rows {first}..{end} within {cap}"
                );
            }
        }

        let now = cursor_row(grid);
        let near = |rng: &mut Rng| now.saturating_sub(rng.below(260) as u64) + rng.below(2) as u64;
        assert_eq!(
            new_output(grid, None, None),
            legacy_new_output(grid, None, None)
        );
        for _ in 0..16 {
            let seen = OutputCursor {
                row: near(&mut rng),
                column: rng.below(columns + 2),
            };
            let input = (rng.below(3) == 0).then(|| near(&mut rng));
            assert_eq!(
                new_output(grid, Some(seen), input),
                legacy_new_output(grid, Some(seen), input),
                "seed {seed}: output since {seen:?} after input {input:?}"
            );
        }
    }
    assert!(
        history_rows >= HISTORY_ROWS,
        "{history_rows} rows of history"
    );
}

/// Times each converted text reader against its old version, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn text_reader_timings() {
    use std::hint::black_box;

    for history in [10_000, 100_000] {
        let term = timing_term(history);
        let grid = term.grid();
        eprintln!("{history} lines of history, 200x50");
        // A screen reader catching up on a flood: the most rows read out.
        let seen = OutputCursor {
            row: cursor_row(grid) - OUTPUT_READ_ROWS,
            column: 3,
        };
        report(
            "new_output, 200 rows (x100)",
            median_times(
                || {
                    for _ in 0..100 {
                        black_box(new_output(grid, Some(black_box(seen)), None));
                    }
                },
                || {
                    for _ in 0..100 {
                        black_box(legacy_new_output(grid, Some(black_box(seen)), None));
                    }
                },
            ),
        );
        report(
            "accessible viewport text (x100)",
            median_times(
                || {
                    for _ in 0..100 {
                        black_box(accessible_viewport_text(grid, true));
                    }
                },
                || {
                    for _ in 0..100 {
                        black_box(legacy_accessible_viewport_text(grid, true));
                    }
                },
            ),
        );
        let top = grid.topmost_line().0;
        report(
            "rows_text_bounded, all rows, 1 MiB",
            median_times(
                || rows_text_bounded(grid, top, 50, 1 << 20),
                || legacy_rows_text_bounded(grid, top, 50, 1 << 20),
            ),
        );
        let lines: Vec<i32> = (top..50).collect();
        let (mut text, mut pos) = (String::new(), Vec::new());
        let (mut old_text, mut old_pos) = (String::new(), Vec::new());
        report(
            "logical lines, all rows",
            median_times(
                || {
                    let mut first = 0;
                    while first < lines.len() {
                        first =
                            logical_line_into(grid, &lines, first, 200, &mut text, &mut pos).next;
                    }
                },
                || {
                    let mut first = 0;
                    while first < lines.len() {
                        first = legacy_logical_line_into(
                            grid,
                            &lines,
                            first,
                            200,
                            &mut old_text,
                            &mut old_pos,
                        )
                        .next;
                    }
                },
            ),
        );
    }
}
