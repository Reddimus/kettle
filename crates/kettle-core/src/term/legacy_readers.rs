//! The terminal's text readers, and the control API's byte counts, as they
//! were before they read rows through the grid's row visits, and tests that
//! the current ones give the same answers on varied terminals.

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};

use super::*;
use crate::grid_text::legacy_readers::legacy_append_row_text;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

fn legacy_cells_within(
    term: &Term<EventProxy>,
    range: &alacritty_terminal::selection::SelectionRange,
    cap: usize,
) -> Result<(), SelectionTextTooLarge> {
    use alacritty_terminal::index::{Column, Line, Point};
    let columns = term.columns();
    if columns == 0 {
        return Err(SelectionTextTooLarge);
    }
    let mut bytes = 0usize;
    let mut add = |more: usize| {
        bytes = bytes.saturating_add(more);
        if bytes > cap {
            Err(SelectionTextTooLarge)
        } else {
            Ok(())
        }
    };
    for line in range.start.line.0..=range.end.line.0 {
        // A line break, and what a wrapped wide character adds.
        add(8)?;
        let first = if range.is_block || line == range.start.line.0 {
            range.start.column.0
        } else {
            0
        }
        .saturating_sub(1)
        .min(columns - 1);
        let last = if range.is_block || line == range.end.line.0 {
            range.end.column.0
        } else {
            columns - 1
        }
        .min(columns - 1);
        for column in first..=last {
            let cell = &term.grid()[Point::new(Line(line), Column(column))];
            add(cell.c.len_utf8())?;
            for mark in cell.zerowidth().into_iter().flatten() {
                add(mark.len_utf8())?;
            }
        }
    }
    Ok(())
}

fn legacy_screen_text_of(t: &Term<EventProxy>, scrollback_lines: usize) -> ScreenText {
    const MAX_SCROLLBACK_LINES: usize = 10_000;
    let grid = t.grid();
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let history_size = grid.history_size();
    let display_offset = grid.display_offset();
    let take = scrollback_lines.min(history_size).min(MAX_SCROLLBACK_LINES);
    let mut text = String::with_capacity((take + rows) * (cols + 1));
    let mut line = String::with_capacity(cols);
    let display_adjust = if take == 0 { display_offset as i32 } else { 0 };
    for r in -(take as i32)..rows as i32 {
        line.clear();
        // Spacer-aware so the agent screen-scrape doesn't inject a space after
        // every wide (CJK/emoji) glyph.
        legacy_append_row_text(grid, r - display_adjust, cols, &mut line);
        text.push_str(line.trim_end());
        text.push('\n');
    }
    let cur = grid.cursor.point;
    ScreenText {
        text,
        cols,
        rows,
        history_size,
        display_offset,
        cursor: (cur.line.0.max(0) as usize, cur.column.0),
        // DEC ?25 visibility. vim/fzf/less hide the cursor, and an agent
        // placing keystrokes by cursor position needs to know when the
        // reported point is meaningless.
        cursor_visible: t
            .mode()
            .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR),
    }
}

fn legacy_rest_of_row(
    grid: &alacritty_terminal::grid::Grid<alacritty_terminal::term::cell::Cell>,
    line: alacritty_terminal::index::Line,
    column: usize,
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let row = &grid[line];
    for column in column.min(grid.columns())..grid.columns() {
        let cell = &row[alacritty_terminal::index::Column(column)];
        cell.c.hash(&mut hasher);
        cell.zerowidth().hash(&mut hasher);
    }
    hasher.finish()
}

/// The wrap check `commit_local_geometry_inner` made before a resize.
fn legacy_row_above_cursor_wraps(term: &Term<EventProxy>) -> bool {
    let old_columns = term.columns();
    let grid = term.grid();
    let preceding = alacritty_terminal::index::Line(grid.cursor.point.line.0 - 1);
    preceding >= grid.topmost_line()
        && grid[preceding][alacritty_terminal::index::Column(old_columns - 1)]
            .flags
            .contains(alacritty_terminal::term::cell::Flags::WRAPLINE)
}

/// The control API's selection byte count (`kettle-ui` `ctl_read_screen`),
/// with its cap as a parameter.
fn legacy_ctl_selection_fits(term: &Term<EventProxy>, range: &SelectionRange, cap: usize) -> bool {
    let columns = term.columns();
    let mut bytes = 0usize;
    for line in range.start.line.0..=range.end.line.0 {
        // Newline plus wide-cell boundary behavior. Eight bytes is
        // a conservative allowance for both.
        bytes = bytes.saturating_add(8);
        if bytes > cap || columns == 0 {
            return false;
        }
        let start_col = (if range.is_block || line == range.start.line.0 {
            range.start.column.0
        } else {
            0
        })
        // Alacritty includes the leading wide character when a
        // selection starts on its spacer. Count that whole cell,
        // including any combining marks, before allocation.
        .saturating_sub(1)
        .min(columns - 1);
        let end_col = if range.is_block || line == range.end.line.0 {
            range.end.column.0
        } else {
            columns - 1
        }
        .min(columns - 1);
        if start_col > end_col {
            continue;
        }
        for column in start_col..=end_col {
            let cell = &term.grid()[crate::Point::new(crate::Line(line), crate::Column(column))];
            bytes = bytes.saturating_add(cell.c.len_utf8());
            for mark in cell.zerowidth().into_iter().flatten() {
                bytes = bytes.saturating_add(mark.len_utf8());
            }
            if bytes > cap {
                return false;
            }
        }
    }
    true
}

/// The control API's screen byte count (`kettle-ui` `ctl_read_screen`),
/// with its cap as a parameter.
fn legacy_ctl_screen_fits(term: &Term<EventProxy>, scrollback: usize, cap: usize) -> bool {
    const MAX_CTL_SCROLLBACK_LINES: usize = 10_000;
    let columns = term.columns();
    let rows = term.screen_lines();
    let take = scrollback
        .min(term.grid().history_size())
        .min(MAX_CTL_SCROLLBACK_LINES);
    let display_adjust = if take == 0 {
        term.grid().display_offset() as i32
    } else {
        0
    };
    let mut screen_bytes = 0usize;
    let mut screen_fits = columns > 0;
    'screen: for row in -(take as i32)..rows as i32 {
        screen_bytes = screen_bytes.saturating_add(1);
        for column in 0..columns {
            let cell = &term.grid()
                [crate::Point::new(crate::Line(row - display_adjust), crate::Column(column))];
            screen_bytes = screen_bytes.saturating_add(cell.c.len_utf8());
            for mark in cell.zerowidth().into_iter().flatten() {
                screen_bytes = screen_bytes.saturating_add(mark.len_utf8());
            }
            if screen_bytes > cap {
                screen_fits = false;
                break 'screen;
            }
        }
    }
    screen_fits
}

/// A random point of the grid.
fn point(term: &Term<EventProxy>, rng: &mut Rng) -> Point {
    let top = term.topmost_line().0;
    let lines = term.screen_lines() as i32 - top;
    Point::new(
        Line(top + rng.below(lines as usize) as i32),
        Column(rng.below(term.columns())),
    )
}

#[test]
fn terminal_readers_match_legacy() {
    // The direct-row oracle indexes every history row, cold ones included.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    const KINDS: [SelectionType; 4] = [
        SelectionType::Simple,
        SelectionType::Block,
        SelectionType::Lines,
        SelectionType::Semantic,
    ];
    let mut selected_rows = 0;
    for seed in 0..1_000 {
        let mut rng = Rng::new(seed);
        let mut term = varied_term(&mut rng, 30);
        let top = term.topmost_line().0;
        let bottom = term.bottommost_line().0;
        let columns = term.columns();
        assert_eq!(
            row_above_cursor_wraps(term.grid()),
            legacy_row_above_cursor_wraps(&term),
            "seed {seed}: row above the cursor wraps"
        );

        let rows = (bottom - top + 1) as usize;
        let lines: Vec<i32> = if rows <= 100 {
            (top..=bottom).collect()
        } else {
            (0..100).map(|_| top + rng.below(rows) as i32).collect()
        };
        for &line in &lines {
            for column in [0, 1, rng.below(columns), columns - 1, columns, columns + 3] {
                assert_eq!(
                    command_marks::rest_of_row(term.grid(), Line(line), column),
                    legacy_rest_of_row(term.grid(), Line(line), column),
                    "seed {seed}: rest of row {line} from {column}"
                );
            }
        }

        for _ in 0..4 {
            let kind = KINDS[rng.below(KINDS.len())];
            let side = |rng: &mut Rng| [Side::Left, Side::Right][rng.below(2)];
            let mut selection = Selection::new(kind, point(&term, &mut rng), side(&mut rng));
            selection.update(point(&term, &mut rng), side(&mut rng));
            term.selection = Some(selection);
            let Some(range) = term.selection.as_ref().and_then(|s| s.to_range(&term)) else {
                continue;
            };
            selected_rows += (range.end.line.0 - range.start.line.0 + 1) as usize;
            for cap in [0, 7, 8, 9, 40, 500, 5_000, 1 << 20] {
                assert_eq!(
                    cells_within(&term, &range, cap),
                    legacy_cells_within(&term, &range, cap),
                    "seed {seed}: {range:?} within {cap}"
                );
                assert_eq!(
                    selection_range_fits(&term, &range, cap),
                    legacy_ctl_selection_fits(&term, &range, cap),
                    "seed {seed}: control API {range:?} within {cap}"
                );
            }
        }
        term.selection = None;

        let history = term.grid().history_size();
        for scroll in [Scroll::Bottom, Scroll::Delta(1 + rng.below(8) as i32)] {
            term.scroll_display(scroll);
            for scrollback in [0, 1, 5, history, history + 3, 20_000] {
                assert_eq!(
                    screen_text_of(&term, scrollback),
                    legacy_screen_text_of(&term, scrollback),
                    "seed {seed}: screen text with {scrollback} rows of history"
                );
                for cap in [0, 1, columns, 100, 5_000, 1 << 20] {
                    assert_eq!(
                        screen_text_fits(&term, scrollback, cap),
                        legacy_ctl_screen_fits(&term, scrollback, cap),
                        "seed {seed}: screen text with {scrollback} rows within {cap}"
                    );
                }
            }
        }
    }
    assert!(selected_rows >= 100_000, "{selected_rows} rows selected");
}

/// Times the converted terminal readers against their old versions, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn terminal_reader_timings() {
    let mut term = timing_term(100_000);
    report(
        "screen text, 10k rows of history",
        median_times(
            || screen_text_of(&term, 10_000),
            || legacy_screen_text_of(&term, 10_000),
        ),
    );
    report(
        "control API screen count, 10k rows",
        median_times(
            || screen_text_fits(&term, 10_000, usize::MAX),
            || legacy_ctl_screen_fits(&term, 10_000, usize::MAX),
        ),
    );
    select_whole_buffer(&mut term);
    let range = term.selection.as_ref().unwrap().to_range(&term).unwrap();
    report(
        "selection count, all 100k lines",
        median_times(
            || cells_within(&term, &range, usize::MAX),
            || legacy_cells_within(&term, &range, usize::MAX),
        ),
    );
}
