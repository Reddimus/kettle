//! A specialized 2D grid implementation optimized for use in a terminal.

use std::cmp::{max, min};
use std::collections::{BTreeSet, VecDeque};
use std::mem;
use std::ops::{Bound, Deref, Index, IndexMut, Range, RangeBounds};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, Flags, ResetDiscriminant};
use crate::vte::ansi::{CharsetIndex, StandardCharset};

pub mod cold;
#[cfg(test)]
mod cold_store_tests;
#[cfg(test)]
mod cold_tests;
#[cfg(test)]
mod compact_tests;
pub mod resize;
mod row;
mod rows;
#[cfg(test)]
mod rows_tests;
mod storage;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "fuzzing"))]
pub use self::cold::store::unbounded_cold_reads;
pub use self::row::{Row, RowIter};
pub use self::rows::{RowEnd, RowEnds};
use self::storage::Storage;
#[cfg(any(test, feature = "fuzzing"))]
pub use self::storage::{ColdConfig, with_cold_config};

/// Where the next grid's revisions start. Each grid counts from its own
/// start, 2^40 past the previous one, so two grids never share a revision.
static NEXT_REVISION_START: AtomicU64 = AtomicU64::new(0);

/// A grid's revision: see [`Grid::revision`]. A clone counts from a new
/// start, since it changes apart from the grid it was copied from.
#[derive(Debug)]
struct Revision(u64);

impl Revision {
    fn new() -> Self {
        Self(NEXT_REVISION_START.fetch_add(1 << 40, Ordering::Relaxed))
    }

    #[inline]
    fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

impl Default for Revision {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Revision {
    fn clone(&self) -> Self {
        Self::new()
    }
}

pub trait GridCell: Sized {
    /// Check if the cell contains any content.
    fn is_empty(&self) -> bool;

    /// Perform an opinionated cell reset based on a template cell.
    fn reset(&mut self, template: &Self);

    fn flags(&self) -> &Flags;
    fn flags_mut(&mut self) -> &mut Flags;

    /// Move the cells of `cells` onto the end of `into`, leaving a default
    /// cell in each place.
    ///
    /// Compacting history rows moves a run of cells at a time; a type whose
    /// default owns nothing can copy the run and one default instead of
    /// handling each cell.
    #[inline]
    fn take_cells(cells: &mut [Self], into: &mut Vec<Self>)
    where
        Self: Default,
    {
        into.extend(cells.iter_mut().map(mem::take));
    }

    /// Drop every cell of `cells`, leaving it empty.
    #[inline]
    fn clear_cells(cells: &mut Vec<Self>) {
        cells.clear();
    }

    /// Turn the first half of a wide character into a single-width blank
    /// that keeps its attributes. Narrowing the grid to one column does this,
    /// since no row can hold the character there.
    #[inline]
    fn clear_wide_char(&mut self) {
        self.flags_mut().remove(Flags::WIDE_CHAR);
    }

    /// Whether grids of this cell keep history past the hot ring in a cold
    /// store ([`cold::store::ColdStore`]); only [`Cell`] does, and the
    /// three conversions below are identities for it.
    #[doc(hidden)]
    const COLD: bool = false;

    /// `row` as a row of this cell type, if it is [`Cell`].
    #[doc(hidden)]
    #[inline]
    fn cold_row_ref(row: &Row<Cell>) -> Option<&Row<Self>> {
        let _ = row;
        None
    }

    /// `row` as a row of this cell type, if it is [`Cell`].
    #[doc(hidden)]
    #[inline]
    fn from_cold_row(row: Row<Cell>) -> Option<Row<Self>> {
        let _ = row;
        None
    }

    /// `cells` as [`Cell`]s, if they are.
    #[doc(hidden)]
    #[inline]
    fn cold_cells(cells: &[Self]) -> Option<&[Cell]> {
        let _ = cells;
        None
    }

    /// `cells` as this cell type, if it is [`Cell`].
    #[doc(hidden)]
    #[inline]
    fn from_cold_cells(cells: Vec<Cell>) -> Option<Vec<Self>> {
        let _ = cells;
        None
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cursor<T> {
    /// The location of this cursor.
    pub point: Point,

    /// Template cell when using this cursor.
    pub template: T,

    /// Currently configured graphic character sets.
    pub charsets: Charsets,

    /// Tracks if the next call to input will need to first handle wrapping.
    ///
    /// This is true after the last column is set with the input function. Any function that
    /// implicitly sets the line or column needs to set this to false to avoid wrapping twice.
    ///
    /// Tracking `input_needs_wrap` makes it possible to not store a cursor position that exceeds
    /// the number of columns, which would lead to index out of bounds when interacting with arrays
    /// without sanitization.
    pub input_needs_wrap: bool,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Charsets([StandardCharset; 4]);

impl Index<CharsetIndex> for Charsets {
    type Output = StandardCharset;

    fn index(&self, index: CharsetIndex) -> &StandardCharset {
        &self.0[index as usize]
    }
}

impl IndexMut<CharsetIndex> for Charsets {
    fn index_mut(&mut self, index: CharsetIndex) -> &mut StandardCharset {
        &mut self.0[index as usize]
    }
}

#[derive(Debug, Copy, Clone)]
pub enum Scroll {
    Delta(i32),
    PageUp,
    PageDown,
    Top,
    Bottom,
}

#[derive(Clone, Debug, Default)]
struct MarkedLine {
    submitted: u64,
    start: u64,
    end: u64,
    open: bool,
    redrawn: bool,
}

/// Maximum number of recent rows tracked for output announcements.
pub const OUTPUT_READ_ROWS: usize = 200;

/// Source of a row's saved text after scrolls and column edits.
#[derive(Clone, Debug, Default)]
pub struct OutputRow {
    pub source: u64,
    pub keep: usize,
    pub edited: usize,
    pub columns: VecDeque<(u64, usize)>,
}

impl OutputRow {
    const BLANK: (u64, usize) = (u64::MAX, usize::MAX);

    // Only edited columns need an explicit mapping. Unchanged cells
    // before and after them still belong to this row.
    fn edit(&mut self, columns: Range<usize>) -> &mut [(u64, usize)] {
        let original = |i| {
            if i < self.keep {
                (self.source, i)
            } else {
                Self::BLANK
            }
        };
        if self.columns.is_empty() {
            self.edited = columns.start;
        }
        while self.edited > columns.start {
            self.edited -= 1;
            self.columns.push_front(original(self.edited));
        }
        let end = self.edited + self.columns.len();
        self.columns.extend((end..columns.end).map(original));
        &mut self.columns.make_contiguous()[columns.start - self.edited..columns.end - self.edited]
    }

    /// Follow a pending row that a line deletion moved above the reader.
    pub fn reader_row(first: u64, rows: &VecDeque<Self>, mark: u64) -> u64 {
        (first..mark)
            .zip(rows)
            .find(|(_, origin)| origin.source == mark && origin.keep != 0)
            .map_or(mark, |(row, _)| row)
    }

    fn unchanged(source: u64) -> Self {
        Self {
            source,
            keep: usize::MAX,
            edited: usize::MAX,
            columns: VecDeque::new(),
        }
    }
}

/// Layout changes since the reader last observed the grid, in terminal order.
#[derive(Clone, Debug)]
pub enum OutputChange {
    Rows(u64, VecDeque<OutputRow>),
    Reset(Option<BTreeSet<u64>>),
    Archived(Range<u64>),
    Reflow {
        revision: u64,
        mark: u64,
        row: u64,
        origin: u64,
        starts: Vec<u64>,
        columns: usize,
        ends: Vec<RowEnd>,
    },
}

/// Grid based terminal content storage.
///
/// ```notrust
/// ┌─────────────────────────┐  <-- max_scroll_limit + lines
/// │                         │
/// │      UNINITIALIZED      │
/// │                         │
/// ├─────────────────────────┤  <-- self.raw.inner.len()
/// │                         │
/// │      RESIZE BUFFER      │
/// │                         │
/// ├─────────────────────────┤  <-- self.history_size() + lines
/// │                         │
/// │     SCROLLUP REGION     │
/// │                         │
/// ├─────────────────────────┤v lines
/// │                         │|
/// │     VISIBLE  REGION     │|
/// │                         │|
/// ├─────────────────────────┤^ <-- display_offset
/// │                         │
/// │    SCROLLDOWN REGION    │
/// │                         │
/// └─────────────────────────┘  <-- zero
///                           ^
///                        columns
/// ```
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Grid<T> {
    /// Current cursor for writing data.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub cursor: Cursor<T>,

    /// Last saved cursor.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub saved_cursor: Cursor<T>,

    /// Origin mode (DECOM) when the cursor was last saved. DECSC saves it
    /// with the cursor and DECRC restores it, as xterm does.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub saved_origin_mode: bool,

    /// Lines in the grid. Each row holds a list of cells corresponding to the
    /// columns in that row.
    raw: Storage<T>,

    /// Number of columns.
    columns: usize,

    /// Number of visible lines.
    lines: usize,

    /// Offset of displayed area.
    ///
    /// If the displayed region isn't at the bottom of the screen, it stays
    /// stationary while more text is emitted. The scrolling implementation
    /// updates this offset accordingly.
    display_offset: usize,

    /// Maximum number of lines in history.
    max_scroll_limit: usize,

    /// A resize budget, enforced only by the next history-producing scroll.
    #[cfg_attr(feature = "serde", serde(skip))]
    history_limit_on_growth: Option<usize>,

    /// Number of document rows irreversibly removed before the current
    /// scrollback buffer.
    ///
    /// Grid-relative history coordinates are reused once the history limit is
    /// full. Consumers which retain semantic anchors (for example OSC 133
    /// prompt marks) need this monotonically increasing origin to distinguish
    /// a surviving row from unrelated content which later occupies the same
    /// `Line`.
    #[cfg_attr(feature = "serde", serde(skip))]
    history_origin: u64,

    /// Allocations of evicted history rows, kept to store the rows that
    /// scroll into history after them.
    #[cfg_attr(feature = "serde", serde(skip))]
    spare_rows: Vec<Vec<T>>,

    /// Changes with every change to the cells, the size or the history.
    #[cfg_attr(feature = "serde", serde(skip))]
    revision: Revision,

    #[cfg_attr(feature = "serde", serde(skip))]
    marked_line: MarkedLine,
    #[cfg_attr(feature = "serde", serde(skip))]
    after_break: u64,
    #[cfg_attr(feature = "serde", serde(skip))]
    output_changes: VecDeque<OutputChange>,
    #[cfg_attr(feature = "serde", serde(skip))]
    output_mark: Option<u64>,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) changed: Option<Range<u64>>,
}

impl<T: GridCell + Default + PartialEq> Grid<T> {
    pub fn new(lines: usize, columns: usize, max_scroll_limit: usize) -> Grid<T> {
        let mut raw = Storage::with_capacity(lines, columns);
        raw.enable_cold(columns);
        Grid {
            raw,
            max_scroll_limit,
            history_limit_on_growth: None,
            display_offset: 0,
            saved_cursor: Cursor::default(),
            saved_origin_mode: false,
            cursor: Cursor::default(),
            lines,
            columns,
            history_origin: 0,
            spare_rows: Vec::new(),
            revision: Revision::new(),
            marked_line: MarkedLine::default(),
            after_break: 0,
            output_changes: VecDeque::new(),
            output_mark: None,
            changed: None,
        }
    }

    /// A value that changes whenever the cells, the size or the history may
    /// have changed: every mutable access to a row or cell, and every scroll,
    /// resize, reset and history change. A result derived from the cells,
    /// such as a resolved selection, is current while this is unchanged.
    /// Scrolling the view (`scroll_display`) leaves it alone. Two grids never
    /// share a value, so a result from one is never taken for the other's.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision.0
    }

    /// The cursor's document row, including evicted history.
    pub fn cursor_row(&self) -> u64 {
        self.document_row(self.cursor.point.line.max(Line(0)))
    }

    pub(crate) fn mark_output(&mut self) -> Vec<OutputChange> {
        let row = self.cursor_row();
        if row > self.marked_line.end {
            self.finish_command(row);
        }
        self.output_mark = Some(row);
        mem::take(&mut self.output_changes).into()
    }

    pub(crate) fn mark_cursor_line(&mut self) -> u64 {
        let row = self.cursor_row();
        let wraps = self
            .row_ends(..self.cursor.point.line)
            .rev()
            .take(OUTPUT_READ_ROWS)
            .take_while(|(_, end)| end.wraps)
            .count();
        self.marked_line = MarkedLine {
            submitted: row,
            start: row - wraps as u64,
            end: row,
            open: true,
            redrawn: false,
        };
        row
    }

    /// The last row of the command submitted on the marked row, including soft wraps.
    pub fn marked_line_end(&self, submitted: u64) -> u64 {
        if self.marked_line.submitted == submitted {
            self.marked_line.end
        } else {
            submitted
        }
    }

    pub(crate) fn record_wrap(&mut self, from: u64) {
        if self.marked_line.open && self.marked_line.end == from {
            self.marked_line.end = self.cursor_row();
        }
    }

    pub(crate) fn record_move(&mut self, from: Line) {
        if self.cursor.point.line > from {
            let row = self.document_row(from);
            self.after_break = self.after_break.max(row + 1);
            if self.marked_line.open && self.cursor_row() > self.marked_line.end {
                self.finish_command(self.cursor_row());
            }
        }
    }

    pub(crate) fn record_break(&mut self) {
        let row = self.cursor_row();
        self.after_break = self.after_break.max(row + 1);
        self.finish_command(row);
    }

    fn finish_command(&mut self, row: u64) {
        let command = &mut self.marked_line;
        if !command.open || row < command.start {
            return;
        }
        command.open = false;
        let last = command.end;
        command.redrawn |= row < last;
        command.end = last.min(row);
        if self.tracks_output() {
            self.mark_echo(last);
        }
    }

    fn mark_echo(&mut self, last: u64) {
        let command = &self.marked_line;
        // Echoes move with their cells. A later overwrite, even of the same
        // character, replaces the cell and makes the new output readable.
        let start = command
            .start
            .max(last.saturating_sub(OUTPUT_READ_ROWS as u64));
        let top = self.document_row(Line(0));
        let first = start.max(self.document_row(Line(self.raw.ring_top())));
        for n in first..=last.min(top + self.lines as u64 - 1) {
            let line = Line((n as i64 - top as i64) as i32);
            let cells = &mut self[line];
            for cell in &mut cells[..] {
                if !cell.is_empty() {
                    cell.flags_mut().insert(Flags::COMMAND_ECHO);
                }
            }
            if line < 0 {
                cells.compact();
            }
        }
    }

    /// Edits and resizes can put output on a row that held the command.
    pub fn first_output_row(&self, end: u64) -> u64 {
        let command = &self.marked_line;
        if command.redrawn && end == command.end {
            command.start
        } else {
            end.saturating_add(1)
        }
    }

    /// Change [`Grid::revision`] without changing the cells, for a change
    /// that alters what they mean to its readers, such as new semantic
    /// escape characters.
    #[inline]
    pub fn mark_changed(&mut self) {
        self.revision.bump();
    }

    /// Record that `count` of the oldest document rows are gone for good.
    ///
    /// Every site that irreversibly drops rows from the old end of the buffer
    /// must call this. `history_origin` is what lets a consumer holding a
    /// semantic anchor tell a surviving row from unrelated content that later
    /// occupies the same `Line`; a discard that skips it makes those anchors
    /// quietly wrong instead of visibly stale.
    #[inline]
    fn forget_oldest_rows(&mut self, count: u64) {
        self.history_origin = self.history_origin.saturating_add(count);
    }

    /// Update the size of the scrollback history.
    pub fn update_history(&mut self, history_size: usize) {
        self.revision.bump();
        self.history_limit_on_growth = None;
        let current_history_size = self.history_size();
        if current_history_size > history_size {
            let removed = current_history_size - history_size;
            self.remove_oldest_rows(removed);
            self.history_origin = self.history_origin.saturating_add(removed as u64);
        }
        self.display_offset = min(self.display_offset, history_size);
        self.max_scroll_limit = history_size;
        self.raw.update_view(self.display_offset);
    }

    /// Remove the `count` oldest history rows: cold rows first, then the
    /// ring's.
    fn remove_oldest_rows(&mut self, count: usize) {
        let cold = self
            .raw
            .cold_mut()
            .map_or(0, |store| store.evict_front(count as u64) as usize);
        let hot = count - cold;
        if hot > 0 {
            self.raw.shrink_lines(hot);
            // Drop removed ring rows immediately so hidden slots do not retain
            // cleared hyperlink charges or cell extras.
            self.raw.truncate();
        }
    }

    /// Preserve history through resize, then apply the limit on new output.
    pub fn update_history_on_growth(&mut self, history_size: usize) {
        self.revision.bump();
        self.max_scroll_limit = max(self.max_scroll_limit, history_size);
        self.history_limit_on_growth = Some(history_size);
    }

    pub fn scroll_display(&mut self, scroll: Scroll) {
        self.display_offset = match scroll {
            Scroll::Delta(count) => min(
                self.display_offset.saturating_add_signed(count as isize),
                self.history_size(),
            ),
            Scroll::PageUp => min(self.display_offset + self.lines, self.history_size()),
            Scroll::PageDown => self.display_offset.saturating_sub(self.lines),
            Scroll::Top => self.history_size(),
            Scroll::Bottom => 0,
        };
        self.raw.update_view(self.display_offset);
    }

    fn increase_scroll_limit(&mut self, count: usize) {
        let count = min(count, self.max_scroll_limit - self.history_size());
        if count != 0 {
            let max_len = self.max_scroll_limit.saturating_add(self.lines);
            self.raw.initialize_history(count, self.columns, max_len);
        }
    }

    fn decrease_scroll_limit(&mut self, count: usize) {
        let count = min(count, self.history_size());
        if count != 0 {
            self.raw.shrink_lines(min(count, self.history_size()));
            self.display_offset = min(self.display_offset, self.history_size());
        }
    }

    #[inline]
    pub fn scroll_down<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.revision.bump();
        // When rotating the entire region, just reset everything.
        if region.end - region.start <= positions {
            self.record_erase(region.clone(), 0);
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        self.record_scroll(region, positions as i32, None);

        // Which implementation we can use depends on the existence of a scrollback history.
        //
        // Since a scrollback history prevents us from rotating the entire buffer downwards, we
        // instead have to rely on a slower, swap-based implementation.
        if self.max_scroll_limit == 0 {
            // Swap the lines fixed at the bottom to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the top, to make sure the fixed lines aren't swapped with each
            // other.
            let screen_lines = self.screen_lines() as i32;
            for i in (region.end.0..screen_lines).map(Line::from) {
                self.raw.swap(i, i - positions as i32);
            }

            // Rotate the entire line buffer downward.
            self.raw.rotate_down(positions);

            // Ensure all new lines are fully cleared.
            for i in (0..positions).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            // Swap the fixed lines at the top back into position.
            for i in (0..region.start.0).map(Line::from) {
                self.raw.swap(i, i + positions);
            }
        } else {
            // Subregion rotation.
            self.raw.unwrap_lines(region);
            if !self.raw.rotate_lines(region.clone(), positions, false) {
                let range = (region.start + positions).0..region.end.0;
                for line in range.rev().map(Line::from) {
                    self.raw.swap(line, line - positions);
                }
            }

            let range = region.start.0..(region.start + positions).0;
            for line in range.rev().map(Line::from) {
                self.raw[line].reset(&self.cursor.template);
            }
        }
    }

    /// Move lines at the bottom toward the top.
    ///
    /// This is the performance-sensitive part of scrolling.
    pub fn scroll_up<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.revision.bump();
        // When rotating the entire region with fixed lines at the top, just reset everything.
        if region.end - region.start <= positions && region.start != 0 {
            self.record_erase(region.clone(), 0);
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        // The hot ring takes at most a region's rows per scroll; callers
        // never scroll by more, and a longer scroll is the same as several.
        let step = max(region.end.0, 1) as usize;
        if self.raw.is_cold() && region.start == 0 && positions > step {
            let mut left = positions;
            while left > 0 {
                let count = min(left, step);
                self.scroll_up(region, count);
                left -= count;
            }
            return;
        }

        if region.start == 0
            && positions != 0
            && let Some(limit) = self.history_limit_on_growth.take()
        {
            self.update_history(limit);
        }

        // Only rotate the entire history if the active region starts at the top.
        if region.start == 0 {
            // Create scrollback for the new lines.
            let history_before = self.history_size();
            if self.raw.is_cold() {
                self.raw
                    .prepare_scroll_cold(positions, self.max_scroll_limit, self.columns);
            } else {
                self.increase_scroll_limit(positions);
            }

            // Keep a scrolled-back viewport on the same rows. Only this branch
            // adds history, so a partial region leaves the offset alone, and
            // the offset never passes the history there is.
            if self.display_offset != 0 {
                self.display_offset = min(self.display_offset + positions, self.history_size());
            }
            let history_added = self.history_size().saturating_sub(history_before);
            let evicted = positions.saturating_sub(history_added);
            self.history_origin = self.history_origin.saturating_add(evicted as u64);

            // Swap the lines fixed at the top to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the bottom, to make sure the fixed lines aren't swapped with
            // each other.
            for i in (0..region.start.0).rev().map(Line::from) {
                self.raw.swap(i, i + positions);
            }

            // Rotate the entire line buffer upward.
            self.raw.rotate(-(positions as isize));

            // Swap the fixed lines at the bottom back into position.
            let screen_lines = self.screen_lines() as i32;
            let fixed = region.end - positions..Line(screen_lines);
            if region.end.0 < screen_lines {
                // Only the region scrolled into history. Fixed rows now have later document indices.
                self.record_scroll(&fixed, positions as i32, None);
            }
            if region.end.0 < screen_lines && !self.raw.rotate_lines(fixed, positions, false) {
                for i in (region.end.0..screen_lines).rev().map(Line::from) {
                    self.raw.swap(i, i - positions);
                }
            }
        } else {
            // Rotate lines without moving anything into history.
            self.record_scroll(region, -(positions as i32), None);
            self.raw.unwrap_lines(region);
            if !self.raw.rotate_lines(region.clone(), positions, true) {
                for i in (region.start.0..region.end.0 - positions as i32).map(Line::from) {
                    self.raw.swap(i, i + positions);
                }
            }
        }

        if region.start == 0 {
            self.compact_new_history(region.end, positions);
        }

        // Ensure all new lines are fully cleared.
        for i in (region.end.0 - positions as i32..region.end.0).map(Line::from) {
            self.raw[i].reset(&self.cursor.template);
        }
        self.debug_assert_screen_full();
        if region.start == 0 {
            self.raw.update_view(self.display_offset);
        }
    }

    /// Compact the rows a scroll just moved into history.
    ///
    /// The full-width buffer each one used goes to a row that the scroll
    /// clears at the bottom of the region, and the small allocations of the
    /// rows it evicts store the next ones (see [`Row::recycle`]).
    #[inline(never)]
    fn compact_new_history(&mut self, end: Line, positions: usize) {
        // Only rows in the ring; with a cold store a scroll can move rows
        // straight past a tiny hot ring.
        let retained = min(positions, self.raw.hot_rows());
        for i in 0..retained as i32 {
            let cleared = end - positions + i;
            // A scroll by more than its region also clears history rows.
            if cleared.0 < 0 {
                continue;
            }
            let (history, cleared) = self.raw.pair_mut(Line(-1 - i), cleared);
            Row::recycle(history, cleared, &mut self.spare_rows);
        }
    }

    /// Store every cell of the rows on screen, and compact the history rows.
    ///
    /// Resizing can bring history rows on screen and reflow rows into history
    /// at full width.
    fn settle_rows(&mut self) {
        for line in (0..self.lines as i32).map(Line::from) {
            self.raw[line].make_full();
        }
        // Cold rows are stored apart; only the ring's are compacted.
        for line in (self.raw.ring_top()..0).map(Line::from) {
            self.raw[line].compact();
        }
        self.raw.settle_hot(self.columns);
    }

    /// Rows on screen must store every cell: code that slices a row relies
    /// on it, and only history rows are compact.
    #[inline]
    fn debug_assert_screen_full(&self) {
        #[cfg(debug_assertions)]
        for line in (0..self.lines as i32).map(Line::from) {
            debug_assert!(
                !self.raw[line].is_compact(),
                "compact row on screen at {line:?}"
            );
        }
    }

    pub fn clear_viewport<D>(&mut self)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.revision.bump();
        // Determine how many lines to scroll up by: through the last visible
        // line holding content. Without history the backward walk ends on the
        // top line rather than above it, so count only a line where content
        // was actually found; an empty screen moves nothing into history.
        let end = Point::new(Line(self.lines as i32 - 1), Column(self.columns()));
        let mut iter = self.iter_from(end);
        let mut last_content = None;
        while let Some(cell) = iter.prev() {
            if cell.point.line < 0 {
                break;
            }
            if !cell.is_empty() {
                last_content = Some(cell.point.line);
                break;
            }
        }
        let positions = last_content.map_or(0, |line| (line.0 + 1) as usize);
        let region = Line(0)..Line(self.lines as i32);

        // Clearing moves even the unfinished prompt into history, without a line break.
        let top = self.document_row(Line(0));
        let unfinished = self.after_break.max(top)..top + positions as u64;
        if !unfinished.is_empty() {
            self.record_output_change(OutputChange::Archived(unfinished));
        }
        self.scroll_up(&region, positions);

        // Reset rotated lines.
        for line in (0..(self.lines - positions)).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    /// Completely reset the grid state.
    pub fn reset<D>(&mut self)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.revision.bump();
        self.clear_history();
        // Every visible row is reset below, so advance beyond their identifiers
        // as well. This lets retained semantic anchors fail closed after RIS
        // instead of aliasing freshly cleared screen rows.
        self.history_origin = self.history_origin.saturating_add(self.lines as u64);

        self.saved_cursor = Cursor::default();
        self.saved_origin_mode = false;
        self.cursor = Cursor::default();
        self.display_offset = 0;

        // Reset all visible lines.
        let range = self.topmost_line().0..(self.screen_lines() as i32);
        for line in range.map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }
}

impl<T> Grid<T> {
    fn document_row(&self, line: Line) -> u64 {
        let top = self.history_origin + self.history_size() as u64;
        top.saturating_add_signed(i64::from(line.0))
    }

    pub(crate) fn tracks_output(&self) -> bool {
        self.output_mark.is_some()
    }

    fn record_output_change(&mut self, change: OutputChange) {
        if !self.tracks_output() {
            return;
        }
        if self.output_changes.len() == OUTPUT_READ_ROWS {
            // Keep the row numbers of evicted edits. Clearing the interval
            // between two such edits would repeat unrelated text.
            let mut stale = Some(BTreeSet::new());
            for lost in self.output_changes.drain(..2) {
                match lost {
                    OutputChange::Reset(rows) => stale = rows,
                    OutputChange::Rows(first, rows) => {
                        let Some(edits) = &mut stale else { break };
                        for (i, row) in (first..).zip(rows) {
                            if row.source != i || row.keep != usize::MAX || !row.columns.is_empty()
                            {
                                edits.insert(i);
                            }
                        }
                        if edits.len() > 2 * OUTPUT_READ_ROWS {
                            stale = None;
                        }
                    }
                    _ => (),
                }
            }
            if stale.as_ref().is_none_or(|rows| !rows.is_empty()) {
                self.output_changes.push_front(OutputChange::Reset(stale));
            }
        }
        self.output_changes.push_back(change);
    }

    // One source per observed row, independent of how many times a program
    // inserts, deletes or clears lines between accessibility updates.
    fn output_rows_mut(&mut self, range: Range<u64>) -> &mut [OutputRow] {
        let Some(mark) = self.output_mark else {
            return &mut [];
        };
        let limit = OUTPUT_READ_ROWS as u64;
        let start = range.start.max(mark.saturating_sub(limit));
        let end = range.end.min(mark.saturating_add(limit));
        if start >= end {
            return &mut [];
        }
        if !matches!(self.output_changes.back(), Some(OutputChange::Rows(..))) {
            self.record_output_change(OutputChange::Rows(start, VecDeque::new()));
        }
        let Some(OutputChange::Rows(first, rows)) = self.output_changes.back_mut() else {
            unreachable!();
        };
        while start < *first {
            *first -= 1;
            rows.push_front(OutputRow::unchanged(*first));
        }
        rows.extend((*first + rows.len() as u64..end).map(OutputRow::unchanged));
        &mut rows.make_contiguous()[(start - *first) as usize..(end - *first) as usize]
    }

    pub(crate) fn record_scroll(
        &mut self,
        lines: &Range<Line>,
        delta: i32,
        columns: Option<Range<usize>>,
    ) where
        T: GridCell + Default + PartialEq,
    {
        let rows = self.document_row(lines.start)..self.document_row(lines.end);
        if rows.is_empty() || delta == 0 {
            return;
        }
        let command = &self.marked_line;
        if self.tracks_output() && rows.start <= command.end && command.start < rows.end {
            if command.open {
                self.mark_echo(command.end);
            }
            self.marked_line.redrawn = true;
        }
        if columns.is_none() && rows.start < self.after_break && self.after_break <= rows.end {
            self.after_break = self
                .after_break
                .saturating_add_signed(i64::from(delta))
                .clamp(rows.start, rows.end);
        }
        let lines = self.output_rows_mut(rows);
        let n = lines.len();
        let count = n.min(delta.unsigned_abs() as usize);
        let blank = if delta > 0 { 0..count } else { n - count..n };
        if let Some(columns) = columns {
            // A horizontal margin moves only part of each row.
            for i in 0..n - count {
                let at = if delta > 0 { n - count - 1 - i } else { i };
                let (before, after) = lines.split_at_mut(at + count);
                before[at]
                    .edit(columns.clone())
                    .swap_with_slice(after[0].edit(columns.clone()));
            }
            for line in &mut lines[blank] {
                line.edit(columns.clone()).fill(OutputRow::BLANK);
            }
        } else {
            if delta > 0 {
                lines.rotate_right(count);
            } else {
                lines.rotate_left(count);
            }
            lines[blank].fill(OutputRow::default());
        }
    }

    pub(crate) fn record_edit(&mut self, line: Line, cols: Range<Column>, shift: i32) {
        if !self.tracks_output() || cols.is_empty() {
            return;
        }
        let row = self.document_row(line);
        let cols = cols.start.0..cols.end.0;
        let [line] = self.output_rows_mut(row..row + 1) else {
            return;
        };
        if line.columns.is_empty() && line.keep <= cols.start {
            return;
        }
        let cells = line.edit(cols);
        let count = (shift.unsigned_abs() as usize).min(cells.len());
        if shift > 0 {
            cells.rotate_right(count);
            cells[..count].fill(OutputRow::BLANK);
        } else if shift < 0 {
            cells.rotate_left(count);
            let from = cells.len() - count;
            cells[from..].fill(OutputRow::BLANK);
        } else {
            cells.fill(OutputRow::BLANK);
        }
    }

    pub(crate) fn record_erase(&mut self, lines: Range<Line>, keep: usize) {
        if lines.is_empty() {
            return;
        }
        let rows = self.document_row(lines.start)..self.document_row(lines.end);
        if keep == 0 && rows.start < self.after_break && self.after_break <= rows.end {
            self.after_break = rows.start;
        }
        for row in self.output_rows_mut(rows) {
            row.keep = row.keep.min(keep);
            row.columns.truncate(keep.saturating_sub(row.edited));
        }
    }

    /// Reset a visible region within the grid.
    pub fn reset_region<D, R: RangeBounds<Line>>(&mut self, bounds: R)
    where
        T: ResetDiscriminant<D> + GridCell + Default,
        D: PartialEq,
    {
        self.revision.bump();
        let start = match bounds.start_bound() {
            Bound::Included(line) => *line,
            Bound::Excluded(line) => *line + 1,
            Bound::Unbounded => Line(0),
        };

        let end = match bounds.end_bound() {
            Bound::Included(line) => *line + 1,
            Bound::Excluded(line) => *line,
            Bound::Unbounded => Line(self.screen_lines() as i32),
        };

        debug_assert!(start < self.screen_lines() as i32);
        debug_assert!(end <= self.screen_lines() as i32);

        self.record_erase(start..end, 0);
        for line in (start.0..end.0).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    #[inline]
    pub fn clear_history(&mut self) {
        self.revision.bump();
        // Explicitly purge all lines from history.
        let removed = self.history_size();
        let cold = self.raw.cold_rows();
        self.raw.drop_cold_store();
        self.raw.shrink_lines(removed - cold);
        // Drop hidden ring rows immediately so cleared scrollback releases its
        // hyperlink charges and cell extras even when the ring is under
        // `MAX_CACHE_SIZE`.
        self.raw.truncate();
        // Keep the first active-screen row's document identifier stable:
        // before the purge it was `origin + removed`, afterwards history is
        // empty and `origin` must therefore advance by the same amount.
        self.history_origin = self.history_origin.saturating_add(removed as u64);

        // Reset display offset.
        self.display_offset = 0;
        self.raw.update_view(0);
    }

    /// The cold store, if this grid keeps one: history rows older than
    /// the hot ring.
    #[inline]
    pub fn cold_store(&self) -> Option<&cold::store::ColdStore> {
        self.raw.cold()
    }

    /// Reads of cold rows outside the view window through `Index<Line>`:
    /// the readers in `rows.rs` never make one.
    #[inline]
    pub fn cold_fallback_reads(&self) -> u64 {
        self.raw
            .cold()
            .map_or(0, cold::store::ColdStore::fallback_reads)
    }

    /// Whether this grid keeps history past its hot ring in a cold store.
    #[inline]
    pub fn keeps_cold_history(&self) -> bool {
        self.raw.is_cold()
    }

    /// What this grid's cold stores have done, for tests and measurements.
    pub fn cold_stats(&self) -> cold::store::Stats {
        self.raw.cold_stats()
    }

    /// History rows in the hot ring.
    #[inline]
    pub fn hot_history_rows(&self) -> usize {
        self.raw.hot_rows()
    }

    /// Every row the ring buffer holds, hidden ones included.
    #[cfg(test)]
    pub(crate) fn buffer_rows(&self) -> &[Row<T>] {
        self.raw.buffer_rows()
    }

    /// The topmost line in the ring; lines above it are cold. It is
    /// [`Dimensions::topmost_line`] when the grid keeps no cold rows.
    #[inline]
    pub fn ring_top_line(&self) -> Line {
        Line(self.raw.ring_top())
    }

    /// Clear `PARTIAL_WRAPLINE` on every cold row (design section 5.5,
    /// step 2): rows written before this read back without it.
    pub fn clear_cold_partial_wraps(&mut self) {
        if let Some(store) = self.raw.cold_mut()
            && !store.is_empty()
        {
            store.clear_partial_wraps();
            self.revision.bump();
        }
    }

    /// This is used only for initializing after loading ref-tests.
    #[inline]
    pub fn initialize_all(&mut self)
    where
        T: GridCell + Default,
    {
        // Remove all cached lines to clear them of any content.
        self.truncate();

        // Initialize everything with empty new lines.
        self.raw
            .initialize(self.max_scroll_limit - self.history_size(), self.columns);
    }

    /// This is used only for truncating before saving ref-tests.
    #[inline]
    pub fn truncate(&mut self) {
        self.revision.bump();
        self.raw.truncate();
    }

    /// Monotonic document-row identifier of the oldest retained history row,
    /// or of the first active row when history is empty.
    #[inline]
    pub fn history_origin(&self) -> u64 {
        self.history_origin
    }

    /// Iterate over all cells in the grid starting at a specific point.
    #[inline]
    pub fn iter_from(&self, point: Point) -> GridIterator<'_, T> {
        let end = Point::new(self.bottommost_line(), self.last_column());
        GridIterator {
            grid: self,
            point,
            end,
        }
    }

    /// Iterate over all visible cells.
    ///
    /// This is slightly more optimized than calling `Grid::iter_from` in combination with
    /// `Iterator::take_while`.
    #[inline]
    pub fn display_iter(&self) -> GridIterator<'_, T> {
        let last_column = self.last_column();
        let start = Point::new(Line(-(self.display_offset() as i32) - 1), last_column);
        let end_line = min(start.line + self.screen_lines(), self.bottommost_line());
        let end = Point::new(end_line, last_column);

        GridIterator {
            grid: self,
            point: start,
            end,
        }
    }

    #[inline]
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    #[inline]
    pub fn cursor_cell(&mut self) -> &mut T
    where
        T: Default,
    {
        let point = self.cursor.point;
        &mut self[point.line][point.column]
    }
}

impl<T: PartialEq> PartialEq for Grid<T> {
    fn eq(&self, other: &Self) -> bool {
        // Compare struct fields and check result of grid comparison.
        self.raw.eq(&other.raw)
            && self.columns.eq(&other.columns)
            && self.lines.eq(&other.lines)
            && self.display_offset.eq(&other.display_offset)
    }
}

impl<T> Index<Line> for Grid<T> {
    type Output = Row<T>;

    #[inline]
    fn index(&self, index: Line) -> &Row<T> {
        &self.raw[index]
    }
}

impl<T> IndexMut<Line> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Row<T> {
        self.revision.bump();
        if self.output_mark.is_some() {
            let row = self.document_row(index);
            let changed = self.changed.get_or_insert(row..row + 1);
            changed.start = changed.start.min(row);
            changed.end = changed.end.max(row + 1);
        }
        &mut self.raw[index]
    }
}

impl<T> Index<Point> for Grid<T> {
    type Output = T;

    #[inline]
    fn index(&self, point: Point) -> &T {
        &self[point.line][point.column]
    }
}

impl<T: Default> IndexMut<Point> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, point: Point) -> &mut T {
        &mut self[point.line][point.column]
    }
}

/// Grid dimensions.
pub trait Dimensions {
    /// Total number of lines in the buffer, this includes scrollback and visible lines.
    fn total_lines(&self) -> usize;

    /// Height of the viewport in lines.
    fn screen_lines(&self) -> usize;

    /// Width of the terminal in columns.
    fn columns(&self) -> usize;

    /// Index for the last column.
    #[inline]
    fn last_column(&self) -> Column {
        Column(self.columns() - 1)
    }

    /// Line farthest up in the grid history.
    #[inline]
    fn topmost_line(&self) -> Line {
        Line(-(self.history_size() as i32))
    }

    /// Line farthest down in the grid history.
    #[inline]
    fn bottommost_line(&self) -> Line {
        Line(self.screen_lines() as i32 - 1)
    }

    /// Number of invisible lines part of the scrollback history.
    #[inline]
    fn history_size(&self) -> usize {
        self.total_lines().saturating_sub(self.screen_lines())
    }
}

impl<G> Dimensions for Grid<G> {
    #[inline]
    fn total_lines(&self) -> usize {
        self.raw.len()
    }

    #[inline]
    fn screen_lines(&self) -> usize {
        self.lines
    }

    #[inline]
    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
impl Dimensions for (usize, usize) {
    fn total_lines(&self) -> usize {
        self.0
    }

    fn screen_lines(&self) -> usize {
        self.0
    }

    fn columns(&self) -> usize {
        self.1
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Indexed<T> {
    pub point: Point,
    pub cell: T,
}

impl<T> Deref for Indexed<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.cell
    }
}

/// Grid cell iterator.
pub struct GridIterator<'a, T> {
    /// Immutable grid reference.
    grid: &'a Grid<T>,

    /// Current position of the iterator within the grid.
    point: Point,

    /// Last cell included in the iterator.
    end: Point,
}

impl<'a, T> GridIterator<'a, T> {
    /// Current iterator position.
    pub fn point(&self) -> Point {
        self.point
    }

    /// Cell at the current iterator position.
    pub fn cell(&self) -> &'a T {
        &self.grid[self.point]
    }
}

impl<'a, T> Iterator for GridIterator<'a, T> {
    type Item = Indexed<&'a T>;

    fn next(&mut self) -> Option<Self::Item> {
        // Stop once we've reached the end of the grid.
        if self.point >= self.end {
            return None;
        }

        match self.point {
            Point { column, .. } if column >= self.grid.last_column() => {
                self.point.column = Column(0);
                self.point.line += 1;
            }
            _ => self.point.column += Column(1),
        }

        Some(Indexed {
            cell: &self.grid[self.point],
            point: self.point,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.point >= self.end {
            return (0, Some(0));
        }

        let size = if self.point.line == self.end.line {
            (self.end.column - self.point.column).0
        } else {
            let cols_on_first_line = self.grid.columns.saturating_sub(self.point.column.0 + 1);
            let middle_lines = (self.end.line - self.point.line).0 as usize - 1;
            let cols_on_last_line = self.end.column + 1;

            cols_on_first_line + middle_lines * self.grid.columns + cols_on_last_line.0
        };

        (size, Some(size))
    }
}

/// Bidirectional iterator.
pub trait BidirectionalIterator: Iterator {
    fn prev(&mut self) -> Option<Self::Item>;
}

impl<T> BidirectionalIterator for GridIterator<'_, T> {
    fn prev(&mut self) -> Option<Self::Item> {
        let topmost_line = self.grid.topmost_line();
        let last_column = self.grid.last_column();

        // Stop once we've reached the end of the grid.
        if self.point <= Point::new(topmost_line, Column(0)) {
            return None;
        }

        match self.point {
            Point {
                column: Column(0), ..
            } => {
                self.point.column = last_column;
                self.point.line -= 1;
            }
            _ => self.point.column -= Column(1),
        }

        Some(Indexed {
            cell: &self.grid[self.point],
            point: self.point,
        })
    }
}
