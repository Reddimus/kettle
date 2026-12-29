//! Reads of rows that do not depend on how the grid stores them.
//!
//! Every row, history included, is read through a borrow that lasts only as
//! long as the call: [`Grid::with_row`] for one row, [`Grid::visit_rows`] and
//! [`Grid::visit_rows_rev`] for a range in order, and
//! [`Grid::visit_cells_after`] and [`Grid::visit_cells_before`] for the cells
//! on either side of a point. [`Grid::row_end`], [`Grid::row_ends`],
//! [`Grid::row_occupied`] and [`Grid::row_is_clear`] answer how a row ends
//! without handing out its cells. A reader that goes through these, rather
//! than holding `&Row` from `grid[line]`, keeps working when history rows are
//! kept in another form and rebuilt only for the call.

use std::cmp::{max, min};
use std::iter::FusedIterator;
use std::ops::{Bound, ControlFlow, Range, RangeBounds};

use super::{Dimensions, Grid, GridCell, Row};
use crate::index::{Column, Line, Point};
use crate::term::cell::Flags;

/// How a row ends, from its last column alone: what a walk along
/// soft-wrapped lines needs.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RowEnd {
    /// The last column has [`Flags::WRAPLINE`]: the row's line continues on
    /// the next row.
    pub wraps: bool,
    /// The last column is a [`Flags::LEADING_WIDE_CHAR_SPACER`], the blank
    /// left where a wide character did not fit and moved to the next row.
    pub leading_spacer: bool,
}

impl RowEnd {
    /// The end of `row`, whose last column is `last`.
    #[inline]
    pub(super) fn of<T: GridCell>(row: &Row<T>, last: Column) -> Self {
        let flags = *row[last].flags();
        Self {
            wraps: flags.contains(Flags::WRAPLINE),
            leading_spacer: flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
        }
    }
}

impl<T: GridCell> Grid<T> {
    /// How row `line` ends. Only its last cell is read.
    ///
    /// `line` must be in the grid, from [`Dimensions::topmost_line`] to
    /// [`Dimensions::bottommost_line`].
    #[inline]
    pub fn row_end(&self, line: Line) -> RowEnd {
        if self.raw.is_cold_line(line) && self.raw.is_cold() {
            return self.raw.cold_row_end(line);
        }
        RowEnd::of(&self.raw[line], self.last_column())
    }

    /// The written end of row `line`: the columns up to and including its
    /// last cell with content ([`GridCell::is_empty`] false), the cells that
    /// resizing keeps. Zero when every cell is empty, as [`Row::is_clear`]
    /// tests; see [`Row::occupied`].
    ///
    /// `line` must be in the grid, from [`Dimensions::topmost_line`] to
    /// [`Dimensions::bottommost_line`].
    #[inline]
    pub fn row_occupied(&self, line: Line) -> Column {
        if self.raw.is_cold_line(line) && self.raw.is_cold() {
            return self.raw.cold_row_occupied(line);
        }
        self.raw[line].occupied()
    }

    /// Whether every cell of row `line` is empty, as [`Row::is_clear`] tests.
    ///
    /// `line` must be in the grid, from [`Dimensions::topmost_line`] to
    /// [`Dimensions::bottommost_line`].
    #[inline]
    pub fn row_is_clear(&self, line: Line) -> bool {
        if self.raw.is_cold_line(line) && self.raw.is_cold() {
            return self.raw.cold_row_is_clear(line);
        }
        self.raw[line].is_clear()
    }

    /// [`Grid::row_end`] of each row of `lines` that is in the grid, from the
    /// top; [`DoubleEndedIterator::rev`] walks them from the bottom. Walks
    /// that follow soft wraps take one row at a time from it.
    #[inline]
    pub fn row_ends(&self, lines: impl RangeBounds<Line>) -> RowEnds<'_, T> {
        RowEnds {
            grid: self,
            lines: self.clamp_lines(lines),
        }
    }

    /// Call `f` with row `line`. The borrow lasts only for the call.
    ///
    /// `line` must be in the grid, from [`Dimensions::topmost_line`] to
    /// [`Dimensions::bottommost_line`].
    #[inline]
    pub fn with_row<R>(&self, line: Line, f: impl FnOnce(&Row<T>) -> R) -> R {
        if self.raw.is_cold_line(line) && self.raw.is_cold() {
            return self.raw.with_cold_row(line, f);
        }
        f(&self.raw[line])
    }

    /// Call `f` with each row of `lines` that is in the grid, from the top,
    /// until it breaks. Each borrow lasts only for its call.
    #[inline]
    pub fn visit_rows<B>(
        &self,
        lines: impl RangeBounds<Line>,
        mut f: impl FnMut(Line, &Row<T>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let lines = self.clamp_lines(lines);
        let ring = max(lines.start, self.raw.ring_top());
        if lines.start < ring {
            self.raw
                .visit_cold(lines.start..min(ring, lines.end), false, &mut f)?;
        }
        for line in (ring..lines.end).map(Line) {
            f(line, &self.raw[line])?;
        }
        ControlFlow::Continue(())
    }

    /// [`Grid::visit_rows`] from the bottom of `lines` up.
    #[inline]
    pub fn visit_rows_rev<B>(
        &self,
        lines: impl RangeBounds<Line>,
        mut f: impl FnMut(Line, &Row<T>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let lines = self.clamp_lines(lines);
        let ring = max(lines.start, self.raw.ring_top());
        for line in (ring..lines.end).rev().map(Line) {
            f(line, &self.raw[line])?;
        }
        if lines.start < ring {
            self.raw
                .visit_cold(lines.start..min(ring, lines.end), true, &mut f)?;
        }
        ControlFlow::Continue(())
    }

    /// Call `f` with each cell after `point`, in reading order to the last
    /// cell of the grid, until it breaks: the cells [`Grid::iter_from`]
    /// gives, one row at a time.
    pub fn visit_cells_after<B>(
        &self,
        point: Point,
        mut f: impl FnMut(Point, &T) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let columns = self.columns();
        let first = if point.column.0 + 1 >= columns {
            point.line + 1
        } else {
            point.line
        };
        self.visit_rows(first.., |line, row| {
            let start = if line == point.line {
                point.column.0 + 1
            } else {
                0
            };
            for column in (start..columns).map(Column) {
                f(Point::new(line, column), &row[column])?;
            }
            ControlFlow::Continue(())
        })
    }

    /// Call `f` with each cell before `point`, in reverse reading order to
    /// the first cell of history, until it breaks: the cells
    /// [`BidirectionalIterator::prev`](super::BidirectionalIterator::prev)
    /// gives from `point`, one row at a time.
    pub fn visit_cells_before<B>(
        &self,
        point: Point,
        mut f: impl FnMut(Point, &T) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let last = self.last_column();
        self.visit_rows_rev(..=point.line, |line, row| {
            let end = if line == point.line {
                // The column before `point`, as `prev` steps back from it.
                match point.column.0.checked_sub(1) {
                    Some(column) => column,
                    None => return ControlFlow::Continue(()),
                }
            } else {
                last.0
            };
            for column in (0..=end).rev().map(Column) {
                f(Point::new(line, column), &row[column])?;
            }
            ControlFlow::Continue(())
        })
    }

    /// The lines of `lines` that are in the grid.
    #[inline]
    fn clamp_lines(&self, lines: impl RangeBounds<Line>) -> Range<i32> {
        let top = self.topmost_line().0;
        let bottom = self.screen_lines() as i32;
        let start = match lines.start_bound() {
            Bound::Included(line) => line.0,
            Bound::Excluded(line) => line.0.saturating_add(1),
            Bound::Unbounded => top,
        };
        let end = match lines.end_bound() {
            Bound::Included(line) => line.0.saturating_add(1),
            Bound::Excluded(line) => line.0,
            Bound::Unbounded => bottom,
        };
        let start = max(start, top);
        start..max(start, min(end, bottom))
    }
}

/// The [`RowEnd`] of each row of a range: see [`Grid::row_ends`].
#[derive(Clone, Debug)]
pub struct RowEnds<'a, T> {
    grid: &'a Grid<T>,
    lines: Range<i32>,
}

impl<T: GridCell> Iterator for RowEnds<'_, T> {
    type Item = (Line, RowEnd);

    #[inline]
    fn next(&mut self) -> Option<(Line, RowEnd)> {
        let line = Line(self.lines.next()?);
        Some((line, self.grid.row_end(line)))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.lines.size_hint()
    }
}

impl<T: GridCell> DoubleEndedIterator for RowEnds<'_, T> {
    #[inline]
    fn next_back(&mut self) -> Option<(Line, RowEnd)> {
        let line = Line(self.lines.next_back()?);
        Some((line, self.grid.row_end(line)))
    }
}

impl<T: GridCell> ExactSizeIterator for RowEnds<'_, T> {}

impl<T: GridCell> FusedIterator for RowEnds<'_, T> {}
