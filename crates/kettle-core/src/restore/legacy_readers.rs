//! The restore readers as they were before they read rows through the
//! grid's row visits, and tests that the current ones give the same answers
//! on varied terminals.

use alacritty_terminal::grid::GridCell;

use super::*;
use crate::Point;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};
use crate::term::TermSize;

fn legacy_boundary_before_reflow<T: EventListener>(term: &Term<T>, end: u64) -> ReflowBoundary {
    let grid = term.primary_grid();
    let origin = grid.history_origin();
    if end <= origin {
        return ReflowBoundary::Gone(end);
    }
    let top = grid.topmost_line().0;
    let last = grid.last_column();
    let wraps = |line: i32| grid[Line(line)][last].flags.contains(Flags::WRAPLINE);
    let mut cursor_line = grid.cursor.point.line.0;
    while cursor_line > top && wraps(cursor_line - 1) {
        cursor_line -= 1;
    }
    let Ok(mut line) = i32::try_from((end - origin) as i128 - grid.history_size() as i128) else {
        return ReflowBoundary::All;
    };
    if line > cursor_line {
        return ReflowBoundary::All;
    }
    while wraps(line - 1) {
        line += 1;
    }
    ReflowBoundary::LinesAboveCursor((line..cursor_line).filter(|&l| !wraps(l)).count())
}

fn legacy_reflowed_boundary<T: EventListener>(term: &Term<T>, before: ReflowBoundary) -> u64 {
    let lines = match before {
        ReflowBoundary::Gone(end) => return end,
        ReflowBoundary::All => return primary_end_row(term),
        ReflowBoundary::LinesAboveCursor(lines) => lines,
    };
    let grid = term.primary_grid();
    let top = grid.topmost_line().0;
    let last = grid.last_column();
    let wraps = |line: i32| grid[Line(line)][last].flags.contains(Flags::WRAPLINE);
    let mut line = grid.cursor.point.line.0;
    while line > top && wraps(line - 1) {
        line -= 1;
    }
    for _ in 0..lines {
        if line <= top {
            return grid.history_origin();
        }
        line -= 1;
        while line > top && wraps(line - 1) {
            line -= 1;
        }
    }
    (grid.history_origin() as i128 + grid.history_size() as i128 + i128::from(line)) as u64
}

fn legacy_snapshot_from<T: EventListener>(
    term: &Term<T>,
    limit: usize,
    first: u64,
    budget: &mut usize,
) -> Vec<RestoreRow> {
    if limit == 0 || *budget < 16 {
        return Vec::new();
    }
    let grid = term.primary_grid();
    let mut end = grid.screen_lines() as i32;
    while end > grid.cursor.point.line.0 + 1
        && (0..grid.columns()).all(|col| {
            let cell = &grid[Point::new(Line(end - 1), Column(col))];
            cell.is_empty()
        })
    {
        end -= 1;
    }
    // Document row `first` sits at line `first - origin - history`.
    let first_line = i64::try_from(first.saturating_sub(grid.history_origin()))
        .unwrap_or(i64::MAX)
        .saturating_sub(grid.history_size() as i64)
        .min(i64::from(i32::MAX)) as i32;
    let start = (end - limit.min(MAX_RESTORE_LINES) as i32)
        .max(-(grid.history_size() as i32))
        .max(first_line);
    let mut rows = Vec::new();
    for row in (start..end).rev() {
        let mut line = String::new();
        let mut cells = Vec::new();
        let mut protected: Vec<(usize, usize)> = Vec::new();
        let mut previous = None;
        let mut wrapped = grid[Point::new(Line(row), Column(grid.columns() - 1))]
            .flags
            .contains(Flags::WRAPLINE);
        let last = (0..grid.columns()).rfind(|&col| {
            let cell = &grid[Point::new(Line(row), Column(col))];
            wrapped || !cell.is_empty()
        });
        'cells: for col in 0..last.map_or(0, |col| col + 1) {
            let cell = &grid[Point::new(Line(row), Column(col))];
            // Replay writes a wide character's second half, and the blank
            // before one that did not fit, from the character itself. That
            // blank comes from the next row only when that row still starts
            // with the character, in the same style; any other is saved as
            // the blank it shows, so the next row keeps its columns. The
            // blank's protection does not count: replay's wrap gives it the
            // character's, which a protected character's input does too,
            // where saving it as text would add a space to the line.
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || (cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) && row + 1 < end && {
                    let next = &grid[Point::new(Line(row + 1), Column(0))];
                    next.flags.contains(Flags::WIDE_CHAR) && cell_style(next) == cell_style(cell)
                })
            {
                continue;
            }
            let style = cell_style(cell);
            let mut part = String::new();
            if previous != Some(style) {
                part.push_str("\x1b[0");
                for (flag, sgr) in [
                    (Flags::BOLD, ";1"),
                    (Flags::DIM, ";2"),
                    (Flags::ITALIC, ";3"),
                    (Flags::UNDERLINE, ";4"),
                    (Flags::DOUBLE_UNDERLINE, ";4:2"),
                    (Flags::UNDERCURL, ";4:3"),
                    (Flags::DOTTED_UNDERLINE, ";4:4"),
                    (Flags::DASHED_UNDERLINE, ";4:5"),
                    (Flags::BLINK, ";5"),
                    (Flags::INVERSE, ";7"),
                    (Flags::HIDDEN, ";8"),
                    (Flags::STRIKEOUT, ";9"),
                    (Flags::OVERLINE, ";53"),
                ] {
                    if style.3.contains(flag) {
                        part.push_str(sgr);
                    }
                }
                color(&mut part, cell.fg, 38);
                color(&mut part, cell.bg, 48);
                if let Some(underline) = cell.underline_color() {
                    color(&mut part, underline, 58);
                }
                part.push('m');
                previous = Some(style);
            }
            let (ch, marks) =
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
            // A tab is stored as a `'\t'` cell; a blank keeps its column.
            let ch = if ch.is_control() { ' ' } else { ch };
            for ch in std::iter::once(ch).chain(marks.iter().copied()) {
                if line.len() + part.len() + ch.len_utf8() + 4 > MAX_RESTORE_LINE_BYTES {
                    wrapped = false;
                    break 'cells;
                }
                if !ch.is_control() {
                    part.push(ch);
                }
            }
            if !part.is_empty() {
                line.push_str(&part);
                cells.push((line.len(), cell.flags.contains(Flags::GRAPHEME)));
                // DECSCA protection is not SGR: it is saved as runs of cells.
                if cell.flags.contains(Flags::PROTECTED) {
                    let index = cells.len() - 1;
                    match protected.last_mut() {
                        Some((_, end)) if *end == index => *end += 1,
                        _ => protected.push((index, index + 1)),
                    }
                }
            }
        }
        line.push_str("\x1b[0m");
        // `["…",false,[…],[…]],` around the text, then each cell's and run's
        // JSON, with room to spare.
        let cost = line.len()
            + line.bytes().filter(|&b| b == 0x1b).count() * 5
            + line.bytes().filter(|&b| b == b'"' || b == b'\\').count()
            + 19
            + cells
                .iter()
                .map(|(end, _)| end.ilog10() as usize + 11)
                .sum::<usize>()
            + protected
                .iter()
                .map(|&(start, end)| json_digits(start) + json_digits(end) + 4)
                .sum::<usize>();
        if cost > *budget {
            break;
        }
        *budget -= cost;
        rows.push((line, wrapped, cells, protected));
    }
    rows.reverse();
    rows
}

#[test]
fn restore_readers_match_legacy() {
    // The direct-row oracle indexes every history row, cold ones included.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    let mut saved_rows = 0;
    for seed in 0..1_000 {
        let mut rng = Rng::new(seed);
        let mut term = varied_term(&mut rng, 30);
        let grid = term.primary_grid();
        let origin = grid.history_origin();
        let end = primary_end_row(&term);
        for limit in [0, 1, 3, 50, MAX_RESTORE_LINES] {
            for first in [
                0,
                origin + 1,
                end - 1,
                origin + rng.below(1 + (end - origin) as usize) as u64,
            ] {
                for budget in [0, 16, 100, 2_000, 1 << 24] {
                    let (mut new_budget, mut old_budget) = (budget, budget);
                    let rows = snapshot_from(&term, limit, first, &mut new_budget);
                    assert_eq!(
                        (&rows, new_budget),
                        (
                            &legacy_snapshot_from(&term, limit, first, &mut old_budget),
                            old_budget
                        ),
                        "seed {seed}: {limit} rows from {first} within {budget}"
                    );
                    saved_rows += rows.len();
                }
            }
        }

        // Every boundary from below the first row to past the last, read
        // before a resize, then where each lands after it.
        let ends: Vec<u64> = (origin.saturating_sub(2)..=end + 2).collect();
        let before: Vec<ReflowBoundary> = ends
            .iter()
            .map(|&row| {
                let boundary = boundary_before_reflow(&term, row);
                assert_eq!(
                    boundary,
                    legacy_boundary_before_reflow(&term, row),
                    "seed {seed}: boundary at {row}"
                );
                boundary
            })
            .collect();
        term.resize(TermSize::new(1 + rng.below(60), 1 + rng.below(12)));
        for boundary in before.into_iter().chain([
            ReflowBoundary::All,
            ReflowBoundary::LinesAboveCursor(usize::MAX),
        ]) {
            assert_eq!(
                reflowed_boundary(&term, boundary),
                legacy_reflowed_boundary(&term, boundary),
                "seed {seed}: {boundary:?} after a resize"
            );
        }
    }
    assert!(saved_rows >= 300_000, "{saved_rows} rows saved");
}

/// Times the converted restore readers against their old versions, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn restore_reader_timings() {
    use std::hint::black_box;

    for history in [10_000, 100_000] {
        let term = timing_term(history);
        eprintln!("{history} lines of history, 200x50");
        report(
            "restore save, 10k rows",
            median_times(
                || snapshot(&term, MAX_RESTORE_LINES, &mut { usize::MAX }),
                || legacy_snapshot_from(&term, MAX_RESTORE_LINES, 0, &mut { usize::MAX }),
            ),
        );
        let first = primary_end_row(&term) - 5_000;
        report(
            "reflow boundary before and after (x10k)",
            median_times(
                || {
                    for _ in 0..10_000 {
                        let before = boundary_before_reflow(&term, black_box(first));
                        black_box(reflowed_boundary(&term, before));
                    }
                },
                || {
                    for _ in 0..10_000 {
                        let before = legacy_boundary_before_reflow(&term, black_box(first));
                        black_box(legacy_reflowed_boundary(&term, before));
                    }
                },
            ),
        );
    }
}
