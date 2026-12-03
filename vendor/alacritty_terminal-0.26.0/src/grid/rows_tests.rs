//! The storage-independent row reads (`rows.rs`) against direct reads of the
//! rows they describe.

use std::ops::ControlFlow;

use super::row::COMPACT_ROWS;
use super::*;

use crate::event::VoidListener;
use crate::term::Term;
use crate::term::cell::{Cell, Flags};
use crate::term::varied_output::{Rng, varied_term};
use crate::vte::ansi::{Color, NamedColor};

#[track_caller]
fn assert_ends(term: &Term<VoidListener>, case: &str) {
    let grid = term.grid();
    for line in (grid.topmost_line().0..grid.screen_lines() as i32).map(Line) {
        let row = &grid[line];
        let last = &row[grid.last_column()];
        let end = RowEnd {
            wraps: last.flags.contains(Flags::WRAPLINE),
            leading_spacer: last.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
        };
        assert_eq!(grid.row_end(line), end, "{case}: row {line:?}");

        let occupied = row
            .into_iter()
            .rposition(|cell| !cell.is_empty())
            .map_or(0, |column| column + 1);
        assert_eq!(
            grid.row_occupied(line),
            Column(occupied),
            "{case}: occupied {line:?}"
        );
        assert_eq!(
            grid.row_is_clear(line),
            row.is_clear(),
            "{case}: clear row {line:?}"
        );
        assert_eq!(occupied == 0, row.is_clear(), "{case}: clear {line:?}");
    }
}

/// Random output with history: every row's end and written end agree with
/// its cells, with compact history rows and with full-width ones.
#[test]
fn row_end_matches_direct_reads() {
    let mut rng = Rng::new(0x0e4d_5eed);
    let mut rows = 0;
    for case in 0..400 {
        let compact = case % 2 == 0;
        COMPACT_ROWS.with(|on| on.set(compact));
        let term = varied_term(&mut rng, 25);
        COMPACT_ROWS.with(|on| on.set(true));
        rows += term.grid().total_lines();
        assert_ends(&term, &format!("case {case}, compact {compact}"));
    }
    assert!(rows > 4_000, "only {rows} rows were checked");
}

/// Rows whose stored cells, `occ` and trailing cells disagree in the ways a
/// scan bounded by `occ` must get right.
#[test]
fn occupied_follows_the_last_cell_with_content() {
    let text = |row: &mut Row<Cell>, column: usize, c: char| row[Column(column)].c = c;

    // Written cells reset to the default keep `occ` past the content.
    let mut row = Row::<Cell>::new(10);
    for column in 0..10 {
        text(&mut row, column, 'x');
    }
    for column in 3..10 {
        row[Column(column)] = Cell::default();
    }
    assert_eq!(row.occupied(), Column(3));

    // A coloured reset leaves `occ` at zero, and every cell has content.
    let template = Cell {
        bg: Color::Named(NamedColor::Blue),
        ..Cell::default()
    };
    row.reset(&template);
    assert_eq!(row.occupied(), Column(10));

    // A tab and a typed space are empty; a protected blank is not.
    let mut row = Row::<Cell>::new(10);
    text(&mut row, 0, 'a');
    text(&mut row, 1, '\t');
    row[Column(2)].flags.insert(Flags::DRAWN);
    assert_eq!(row.occupied(), Column(1));
    row[Column(6)].flags.insert(Flags::PROTECTED);
    assert_eq!(row.occupied(), Column(7));

    // A row that wraps ends with content.
    let mut row = Row::<Cell>::new(10);
    row[Column(9)].flags.insert(Flags::WRAPLINE);
    assert_eq!(row.occupied(), Column(10));

    // A compact row counts only its stored cells; a blank one is clear.
    let mut row = Row::<Cell>::new(40);
    text(&mut row, 0, 'a');
    text(&mut row, 1, 'b');
    text(&mut row, 2, '\t');
    row.compact();
    assert!(row.is_compact());
    assert_eq!(row.occupied(), Column(2));
    let blank = Row::<Cell>::new_compact(40);
    assert!(blank.is_compact());
    assert_eq!(blank.occupied(), Column(0));

    // `from_vec` may claim more occupied cells than there are.
    let mut cells = vec![Cell::default(); 5];
    cells[1].c = 'z';
    assert_eq!(Row::from_vec(cells, 50).occupied(), Column(2));
}

fn grid_of(rows: &[&str], history: usize) -> Grid<Cell> {
    let lines = rows.len() - history;
    let columns = rows.iter().map(|row| row.chars().count()).max().unwrap();
    let mut grid = Grid::<Cell>::new(lines, columns, history);
    for (index, text) in rows.iter().enumerate() {
        if index != 0 {
            grid.scroll_up::<Color>(&(Line(0)..Line(lines as i32)), 1);
        }
        let line = Line(lines as i32 - 1);
        for (column, c) in text.chars().enumerate() {
            grid[line][Column(column)].c = c;
        }
    }
    grid
}

/// Row ends come in order both ways, and only for rows in the grid.
#[test]
fn row_ends_walk_both_ways_within_the_grid() {
    let mut grid = grid_of(&["ab", "  ", "cd", "e ", "fg"], 3);
    grid[Line(-3)][Column(1)].flags.insert(Flags::WRAPLINE);
    assert_eq!(grid.topmost_line(), Line(-3));

    let lines =
        |ends: Vec<(Line, RowEnd)>| ends.into_iter().map(|(line, _)| line.0).collect::<Vec<_>>();
    assert_eq!(lines(grid.row_ends(..).collect()), [-3, -2, -1, 0, 1]);
    assert_eq!(lines(grid.row_ends(..).rev().collect()), [1, 0, -1, -2, -3]);
    assert_eq!(
        lines(grid.row_ends(Line(-10)..Line(10)).collect()),
        [-3, -2, -1, 0, 1]
    );
    assert_eq!(
        lines(grid.row_ends(Line(-2)..=Line(0)).collect()),
        [-2, -1, 0]
    );
    assert_eq!(lines(grid.row_ends(Line(2)..).collect()), Vec::<i32>::new());
    assert_eq!(
        lines(grid.row_ends(Line(0)..Line(-1)).collect()),
        Vec::<i32>::new()
    );
    assert_eq!(grid.row_ends(Line(-1)..).len(), 3);

    let ends: Vec<_> = grid.row_ends(..).map(|(_, end)| end.wraps).collect();
    assert_eq!(ends, [true, false, false, false, false]);
    let occupied: Vec<_> = (-3..2)
        .map(|line| grid.row_occupied(Line(line)).0)
        .collect();
    assert_eq!(occupied, [2, 0, 2, 1, 2]);
}

/// Visits go in order, stop when asked, and skip lines outside the grid.
#[test]
fn visit_rows_go_in_order_and_stop() {
    let grid = grid_of(&["a", "b", "c", "d", "e"], 2);
    let first = |row: &Row<Cell>| row[Column(0)].c;

    let mut seen = String::new();
    let walk = grid.visit_rows(.., |_, row| {
        seen.push(first(row));
        ControlFlow::<()>::Continue(())
    });
    assert_eq!((walk, seen.as_str()), (ControlFlow::Continue(()), "abcde"));

    let mut seen = String::new();
    let _ = grid.visit_rows_rev(Line(-5)..Line(9), |_, row| {
        seen.push(first(row));
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(seen, "edcba");

    let found = grid.visit_rows(Line(-1).., |line, row| {
        if first(row) == 'd' {
            ControlFlow::Break(line)
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!(found, ControlFlow::Break(Line(1)));

    let mut lines = Vec::new();
    let _ = grid.visit_rows_rev(..=Line(-1), |line, _| {
        lines.push(line.0);
        ControlFlow::<()>::Continue(())
    });
    assert_eq!(lines, [-1, -2]);

    assert_eq!(grid.with_row(Line(-2), first), 'a');
    assert_eq!(grid.with_row(Line(2), first), 'e');
}

/// Cell visits give the cells and points the grid iterator gives, from
/// every point, both ways.
#[test]
fn cell_visits_match_the_grid_iterator() {
    let mut rng = Rng::new(0xce11_5eed);
    for case in 0..40 {
        let term = varied_term(&mut rng, 12);
        let grid = term.grid();
        for line in (grid.topmost_line().0..grid.screen_lines() as i32).map(Line) {
            for column in (0..grid.columns()).map(Column) {
                let point = Point::new(line, column);

                let mut after = Vec::new();
                let _ = grid.visit_cells_after(point, |point, cell| {
                    after.push((point, cell as *const Cell));
                    ControlFlow::<()>::Continue(())
                });
                let expected: Vec<_> = grid
                    .iter_from(point)
                    .map(|cell| (cell.point, cell.cell as *const Cell))
                    .collect();
                assert_eq!(after, expected, "case {case}: after {point:?}");

                let mut before = Vec::new();
                let _ = grid.visit_cells_before(point, |point, cell| {
                    before.push((point, cell as *const Cell));
                    ControlFlow::<()>::Continue(())
                });
                let mut iter = grid.iter_from(point);
                let mut expected = Vec::new();
                while let Some(cell) = iter.prev() {
                    expected.push((cell.point, cell.cell as *const Cell));
                }
                assert_eq!(before, expected, "case {case}: before {point:?}");
            }
        }
    }
}
