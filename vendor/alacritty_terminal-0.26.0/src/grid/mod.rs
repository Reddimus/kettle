//! A specialized 2D grid implementation optimized for use in a terminal.

use std::cmp::{max, min};
use std::mem;
use std::ops::{Bound, Deref, Index, IndexMut, Range, RangeBounds};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, Flags, MAX_ZEROWIDTH_PER_CELL, ResetDiscriminant};
use crate::vte::ansi::{CharsetIndex, StandardCharset};

pub mod cold;
#[cfg(test)]
mod cold_store_tests;
#[cfg(test)]
mod cold_tests;
#[cfg(test)]
mod compact_tests;
mod output;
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
pub use self::output::{ObservedOutput, OutputSnapshot, PreviousRow};
use self::output::{TextColumns, TextKind, Wrap};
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

    /// Whether the output reader can discard this cell at the end of a row.
    fn is_output_padding(&self) -> bool {
        self.is_empty() && !self.flags().contains(Flags::DRAWN)
    }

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
    cold_prefix: bool,
}

#[derive(Clone, Copy, Debug)]
struct Rewrite {
    row: u64,
    next: u32,
    // Repainting a prefix can leave the cursor before the end.
    end: u32,
    // At or before column zero while the rewrite covers the start of the row.
    start: i32,
    // The left margin, where a wrapped reply continues.
    left: u32,
}

#[derive(Clone, Debug)]
struct Repaint {
    point: Point<u64>,
    cell: Cell,
    next: Option<Cell>,
    // The live base, displaced neighbor and possible spacer at a background refresh.
    background: [u64; 3],
    displaced: bool,
    edit: bool,
    overwrite: bool,
    redraw: bool,
}

/// Maximum number of recent rows tracked for output announcements.
pub const OUTPUT_READ_ROWS: usize = 200;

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
    output: Option<Box<ObservedOutput<T>>>,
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
            output: None,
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

    #[inline]
    pub(crate) fn combining_column(&self) -> Column {
        let mut column = self.cursor.point.column;
        if !self.cursor.input_needs_wrap {
            column.0 = column.saturating_sub(1);
        }
        if self[self.cursor.point.line][column]
            .flags()
            .contains(Flags::WIDE_CHAR_SPACER)
        {
            column.0 = column.saturating_sub(1);
        }
        column
    }

    #[inline]
    pub(crate) fn mark_output(&mut self) {
        let row = self.cursor_row();
        if let Some(output) = &self.output
            && let Some(repaint) = &output.repaint
        {
            let column = self.cursor.point.column;
            let pending = if repaint.displaced {
                !self.cursor.input_needs_wrap && column == repaint.point.column
            } else {
                let wrapping = self.cursor.input_needs_wrap
                    && column == repaint.point.column
                    && repaint.cell.flags.contains(Flags::WRAPLINE);
                let marks = repaint.cell.zerowidth().unwrap_or_default();
                let combining = !marks.is_empty()
                    && (column != 0 || self.cursor.input_needs_wrap)
                    && repaint.point.column == self.combining_column();
                wrapping || combining
            };
            if repaint.point.line != row || !pending {
                self.record_replacement();
            }
        }
        if row > self.marked_line.end {
            self.finish_command(row);
        }
    }

    pub(crate) fn mark_cursor_line(&mut self) -> u64 {
        let row = self.cursor_row();
        if !self.tracks_output() {
            return row;
        }
        self.finish_repaint();
        let above = self.raw.hot_rows() + self.cursor.point.line.0 as usize;
        let wraps = self
            .row_ends(..self.cursor.point.line)
            .rev()
            .take(OUTPUT_READ_ROWS.max(above))
            .take_while(|(_, end)| end.wraps)
            .count();
        let first = row - wraps as u64;
        // Discard old command text before a scroll can move unrelated rows here.
        let following = self
            .row_ends(self.cursor.point.line..)
            .take_while(|(_, end)| end.wraps)
            .count();
        let last = row + following as u64;
        self.forget_command(first..last + 1);
        // A scroll can move either end of a long command into the reader's window.
        self.mark_cells(first..row.saturating_sub(OUTPUT_READ_ROWS as u64));
        self.mark_cells(row + 1..last + 1);
        let cold_prefix = wraps >= above && self.raw.cold().is_some_and(|store| store.line_open());
        if cold_prefix {
            // Follow the first hot cell even when a reply pushes it into cold history.
            let edge = self.ring_top_line();
            self.raw[edge][Column(0)]
                .flags_mut()
                .insert(Flags::COLD_ECHO);
        }
        self.marked_line = MarkedLine {
            submitted: row,
            start: first,
            end: row,
            open: true,
            redrawn: false,
            cold_prefix,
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
}

impl Grid<Cell> {
    #[cold]
    pub(crate) fn record_tab(&mut self, start: Column) {
        let row = self.cursor_row();
        let point = self.cursor.point;
        let output = self.output.as_mut().unwrap();
        let previous = output.resume_rewrite(row, start);
        if (start == 0 || previous.is_some_and(|write| start.0 <= write.next as usize))
            && self.raw[point.line][start..point.column]
                .iter()
                .all(Cell::is_output_blank)
        {
            let next = point.column.0 as u32;
            output.rewrite = Some(Rewrite {
                row,
                next,
                end: previous.map_or(next, |write| write.end.max(next)),
                start: previous
                    .filter(|_| start != 0)
                    .map_or(0, |write| write.start),
                left: previous.map_or(0, |write| write.left),
            });
        }
    }

    #[cold]
    pub(crate) fn record_wrap(&mut self, from: u64, margins: Range<Column>) {
        let next = self.cursor_row();
        let echo = self.marked_line.open && self.marked_line.end == from;
        let line = self.cursor.point.line;
        let above = (line > self.ring_top_line()).then(|| line - 1i32);
        let partial = margins != (Column(0)..Column(self.columns));
        let end = if partial {
            // The cursor is still on the last column, which can be right of the margins.
            self.cursor.point.column.0 + 1
        } else {
            let padding = above.is_some_and(|line| self.row_end(line).leading_spacer);
            self.columns - usize::from(padding)
        };
        let (below, revision) = (&self.raw[line], self.revision.0);
        let output_below = |text: &mut TextColumns| {
            !echo
                && text
                    .last(TextKind::Output, line, revision, below, below.len())
                    .is_some()
        };
        let output = self.output.as_mut().unwrap();
        // Wrapping at a scroll margin moves the row up instead of the cursor down.
        if let Some(write) = output.rewrite
            && write.row + 1 == next
        {
            let measured = &mut output.measured;
            let wrap = above.map(|line| Wrap {
                end,
                last: measured.last(TextKind::Glyph, line, revision, &self.raw[line], end),
                partial,
                output_below: &output_below,
            });
            output.save_reply(write.row, wrap);
            // Repeating the letters already on a distant row changes no cells, so save it first.
            if output.rewrite.is_some()
                && output.unsaved(next)
                && output_below(&mut output.measured)
            {
                output.remember(next, below);
            }
            output.rewrite = Some(Rewrite {
                row: next,
                next: margins.start.0 as u32,
                end: 0,
                start: margins.start.0 as i32,
                left: margins.start.0 as u32,
            });
        }
        if let Some(range) = output
            .redraws
            .iter_mut()
            .find(|range| range.contains(&from))
        {
            range.end = range.end.max(from + 2);
        }
        if echo {
            // Finish marking a row before it falls outside the echo window.
            if next > self.marked_line.start + OUTPUT_READ_ROWS as u64 {
                let leaving = next - OUTPUT_READ_ROWS as u64 - 1;
                self.mark_cells(leaving..leaving + 1);
            }
            self.marked_line.end = next;
            self.forget_command(next..next + 1);
        }
    }
}

impl<T: GridCell + Default + PartialEq> Grid<T> {
    #[inline(always)]
    pub(crate) fn record_move(&mut self, from: Line) {
        if self.cursor.point.line > from {
            self.complete_through(self.document_row(from));
        }
    }

    #[inline]
    pub(crate) fn record_break(&mut self) {
        self.complete_through(self.cursor_row());
    }

    fn complete_through(&mut self, row: u64) {
        self.after_break = self.after_break.max(row + 1);
        if let Some(output) = &mut self.output {
            output.complete_through(row);
            if self.marked_line.open {
                let cursor = self.cursor_row();
                // A hard break can end a command before its last echoed row.
                if cursor == row || cursor > self.marked_line.end {
                    self.finish_command(cursor);
                }
            }
        }
    }

    fn finish_command(&mut self, row: u64) {
        let command = &mut self.marked_line;
        // Returning to an unmoved prompt can precede the last echoed keystroke.
        if !command.open || row < command.start && (!command.redrawn || row + 1 < command.start) {
            return;
        }
        command.open = false;
        let last = command.end;
        command.redrawn |= row < last;
        command.end = last.min(row.max(command.start));
        if self.tracks_output() {
            self.finish_repaint();
            if row < last {
                self.forget_command(self.marked_line.start..last + 1);
            }
            self.mark_echo(self.marked_line.start, last);
            let top = self.document_row(Line(0));
            self.marked_line.start = self.marked_line.start.max(top.min(row));
        }
    }

    fn mark_echo(&mut self, start: u64, last: u64) {
        // Echoes move with their cells. A later overwrite, even of the same
        // character, replaces the cell and makes the new output readable.
        let start = start.max(last.saturating_sub(OUTPUT_READ_ROWS as u64));
        self.mark_cells(start..last + 1);
    }

    fn mark_cells(&mut self, rows: Range<u64>) {
        let top = self.document_row(Line(0));
        let first = rows.start.max(self.document_row(Line(self.raw.ring_top())));
        for n in first..rows.end.min(top + self.lines as u64) {
            let line = Line((n as i64 - top as i64) as i32);
            let cells = self.row_mut_unobserved(line);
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
        if !command.open && command.redrawn && end == command.end {
            command
                .start
                .clamp(end.saturating_sub(OUTPUT_READ_ROWS as u64), end)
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
        self.mark_resize();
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

        self.record_scroll(region, positions as i32);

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
        self.scroll_up_unmarked(region, positions);
    }

    // A resize has already advanced the revision for its entire reflow.
    fn scroll_up_unmarked<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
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
                self.record_scroll(&fixed, positions as i32);
            }
            if region.end.0 < screen_lines && !self.raw.rotate_lines(fixed, positions, false) {
                for i in (region.end.0..screen_lines).rev().map(Line::from) {
                    self.raw.swap(i, i - positions);
                }
            }
        } else {
            // Rotate lines without moving anything into history.
            self.record_scroll(region, -(positions as i32));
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
        if self.tracks_output() {
            self.finish_repaint();
            let top = self.document_row(Line(0));
            let end = top + positions as u64;
            let unfinished = self.after_break.max(top)..end;
            let output = self.output.as_mut().unwrap();
            for mut range in output.redraws.drain(..).chain([unfinished]) {
                range.end = range.end.min(end);
                if range.is_empty() {
                    continue;
                }
                output::merge_range(&mut output.archived, range);
                if output.archived.len() > OUTPUT_READ_ROWS {
                    output.archived.remove(0);
                }
            }
        }
        self.scroll_up(&region, positions);

        // Reset rotated lines.
        self.record_erase(Line(0)..Line::from(self.lines - positions), 0);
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

    #[cold]
    pub(crate) fn record_write(&mut self, index: Line) {
        self.finish_repaint();
        let row = self.document_row(index);
        let output = self.output.as_mut().unwrap();
        output.remember(row, &self.raw[index]);
        output.touch(row..row + 1);
    }

    // Reprinting a cell clears its combining marks and soft wrap. Only count
    // an edit if they have not been restored by the time we use the row.
    #[inline]
    fn finish_repaint(&mut self) {
        if let Some(output) = &self.output
            && output.repaint.is_some()
        {
            self.record_replacement();
        }
    }

    #[cold]
    fn record_replacement(&mut self) {
        let output = self.output.as_mut().unwrap();
        let repaint = output.cancel_repaint(self.columns);
        let Point { line: row, column } = repaint.point;
        output.touch(row..row + 1);
        if repaint.redraw {
            output.redraw(row..row + 1);
        }
        if repaint.overwrite && row >= self.history_origin {
            if !repaint.edit {
                output.overwrite(row, column.0);
            }
            if repaint
                .next
                .is_some_and(|cell| !cell.matches_text(' ', &[]))
            {
                output.overwrite(row, column.0 + 1);
            }
        }
        if repaint.edit {
            self.record_row_edit(row, column.0..column.0 + 1, 0, false);
        }
    }

    /// Whether a reader is following edits to this grid.
    pub fn tracks_output(&self) -> bool {
        self.output.is_some()
    }

    pub(crate) fn clear_output_observer(&mut self) {
        self.output = None;
        self.marked_line = MarkedLine::default();
    }

    // Marking echoes and painting the background of blank cells are not text edits.
    #[inline]
    pub(crate) fn row_mut_unobserved(&mut self, line: Line) -> &mut Row<T> {
        self.revision.bump();
        &mut self.raw[line]
    }

    pub(crate) fn row_pair_unobserved(
        &mut self,
        source: Line,
        destination: Line,
    ) -> (&Row<T>, &mut Row<T>) {
        self.revision.bump();
        let (source, dest) = self.raw.pair_mut(source, destination);
        (source, dest)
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

impl Grid<Cell> {
    #[inline]
    pub(crate) fn edit_marks(&mut self, point: Point, edit: impl FnOnce(&mut Cell)) {
        if self.tracks_output() {
            self.edit_observed_marks(point, edit);
        } else {
            edit(&mut self.row_mut_unobserved(point.line)[point.column]);
        }
    }

    #[cold]
    fn edit_observed_marks(&mut self, point: Point, edit: impl FnOnce(&mut Cell)) {
        let before = self.revision.0;
        self.edit_tracked_marks(point, edit);
        self.text_changed(point.line, point.column..point.column + 1, before);
    }

    fn edit_tracked_marks(&mut self, point: Point, edit: impl FnOnce(&mut Cell)) {
        let here = Point::new(self.document_row(point.line), point.column);
        let output = self.output.as_mut().unwrap();
        let Some(repaint) = output.repaint.as_mut().filter(|r| r.point == here) else {
            let cell = &mut self[point];
            cell.flags.remove(Flags::COMPLETED_OUTPUT);
            // Cloning the cell would force a copy of its shared marks at each append.
            let mut before = ['\0'; MAX_ZEROWIDTH_PER_CELL];
            let marks = cell.zerowidth().unwrap_or_default();
            let before = &mut before[..marks.len()];
            before.copy_from_slice(marks);
            edit(cell);
            let changed = before != cell.zerowidth().unwrap_or_default();
            let output = self.output.as_mut().unwrap();
            if changed {
                output.overwrite(here.line, point.column.0);
            }
            if here.line < self.after_break {
                output.redraw(here.line..here.line + 1);
            }
            if point.column == 0
                && here.line > self.history_origin
                && self.row_end(point.line - 1i32).wraps
            {
                self.record_edit(point.line, point.column..point.column + 1, 0);
            }
            return;
        };
        self.revision.bump();
        let cell = &mut self.raw[point.line][point.column];
        edit(cell);
        repaint.overwrite = !repaint
            .cell
            .matches_text(cell.c, cell.zerowidth().unwrap_or_default());
        if repaint
            .cell
            .matches_output(cell.c, cell.zerowidth().unwrap_or_default(), cell.flags)
        {
            // A wrapped wide glyph is complete only when its spacer wraps again.
            let completed = repaint.cell.flags & Flags::COMPLETED_OUTPUT;
            if let Some(next) = repaint.next.take() {
                repaint.point.column += 1;
                repaint.background = [
                    repaint.background[1],
                    repaint.background[2],
                    PreviousRow::UNTRACKED,
                ];
                repaint.displaced = !next.flags.contains(Flags::WIDE_CHAR_SPACER);
                repaint.cell = next;
                repaint.edit = false;
                repaint.overwrite = !repaint.cell.matches_text(' ', &[]);
                if !repaint.displaced {
                    return;
                }
            } else {
                output.repaint = None;
            }
            cell.flags |= completed;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) && point.column > 0 {
                self.raw[point.line][point.column - 1].flags |= completed;
            }
        } else if let Some(marks) = repaint.cell.zerowidth()
            && !marks.is_empty()
            // A presentation selector can still replace the tail at the cap.
            && marks.len() < MAX_ZEROWIDTH_PER_CELL
            && !marks.starts_with(cell.zerowidth().unwrap_or_default())
        {
            self.record_replacement();
        }
    }

    pub(crate) fn displace_repaint(&mut self) {
        if let Some(output) = &mut self.output
            && let Some(repaint) = &mut output.repaint
        {
            repaint.displaced = true;
        }
    }

    #[cold]
    pub(crate) fn prepare_grapheme(&mut self, point: Point, narrowed: bool, marks: &[char]) {
        let output = self.output.as_ref().unwrap();
        if narrowed && output.displaced_blank {
            self.raw[point.line][point.column + 1]
                .flags
                .insert(Flags::COMPLETED_OUTPUT);
        }
        // Reprinting a cluster at its final width can save its own transient shape.
        let cell = &self.raw[point.line][point.column];
        if let Some(repaint) = &output.repaint
            && repaint.point.column == point.column
            && repaint.cell.zerowidth() == Some(marks)
            && (repaint.cell.flags ^ cell.flags).contains(Flags::WIDE_CHAR)
        {
            self.record_replacement();
        }
    }

    #[cold]
    pub(crate) fn can_batch_ascii(&self) -> bool {
        // A width change can temporarily displace a completed cell.
        self.output.as_ref().unwrap().repaint.is_none()
    }

    #[cold]
    pub(crate) fn printing_tab(&mut self, point: Point) {
        if !self[point].zerowidth().unwrap_or_default().is_empty() {
            self.record_write(point.line);
        }
        let tab = Cell {
            c: '\t',
            ..self[point].clone()
        };
        self.printing(point.line, point.column, std::iter::once(tab));
    }

    // Spaces over text act like an erase even if a new word replaces them
    // before the reader refreshes. Padding over blanks isn't a redraw.
    #[cold]
    pub(crate) fn record_print(
        &mut self,
        text: impl ExactSizeIterator<Item = char> + Clone,
        flags: Flags,
        margins: Range<Column>,
    ) -> Flags {
        let point = self.cursor.point;
        self.printing(point.line, point.column, text.clone().map(Cell::from));
        if flags.contains(Flags::WIDE_CHAR_SPACER) {
            return flags;
        }
        // VS15 can restore a space even when the base changed. Check before
        // the first write turns the previous wide glyph's spacer into a blank.
        if flags.contains(Flags::WIDE_CHAR | Flags::GRAPHEME) {
            self.output.as_mut().unwrap().displaced_blank =
                self.raw[point.line][point.column + 1].is_completed_blank();
        }
        let row = self.cursor_row();
        // A variation selector can repaint the same cluster at a different width.
        // Reprinting the base after moving back cancels the pending repaint.
        let mut prior = self.output.as_mut().unwrap().repaint.take_if(|repaint| {
            repaint.point == Point::new(row, point.column)
                && (repaint.displaced
                    || !repaint.cell.flags.contains(Flags::WRAPLINE)
                        && (flags ^ self.raw[point.line][point.column].flags)
                            .contains(Flags::WIDE_CHAR))
        });
        self.finish_repaint();
        let end = self[point.line].occ;
        let output = self.output.as_mut().unwrap();
        let past = point.column.0 + text.len();
        // The matching start of a rewrite can arrive in a separate batch.
        let next = (past + usize::from(flags.contains(Flags::WIDE_CHAR))) as u32;
        // Resuming can apply a pending layout change, which hides a possible wrap.
        let may_wrap = next as usize == margins.end.0
            && output.may_continue(row, |text| {
                let line = point.line + 1;
                // `printing` has already moved on to the revision of this write.
                let revision = self.revision.0.wrapping_add(1);
                line < self.lines && {
                    let below = &self.raw[line];
                    text.last(TextKind::Output, line, revision, below, below.len())
                        .is_some()
                }
            });
        let previous = output.resume_rewrite(row, point.column);
        let starts = (point.column == 0 || point.column == margins.start)
            .then(|| output.reply_start(row, point.column.0..past))
            .flatten();
        let continued =
            previous.filter(|write| starts.is_none() && point.column.0 <= write.next as usize);
        let start = starts.or(continued.map(|write| write.start));
        let mut rewrite = start.is_some();
        if !rewrite && may_wrap {
            output.save_margin_reply();
            // Text beside a reply between the margins is not part of it.
            rewrite = output.previous(row).is_none_or(|old| {
                !old.has_margin() || margins.end < self.columns && old.joined <= point.column.0
            });
        }
        if !rewrite {
            output.save_continuation(row);
        }
        output.rewrite = rewrite.then_some(Rewrite {
            row,
            next,
            end: continued.map_or(next, |write| write.end.max(next)),
            start: start.unwrap_or(point.column.0 as i32),
            left: continued.map_or(margins.start.0 as u32, |write| write.left),
        });
        let mut redraw = row < self.after_break && !output.redrawing(row);
        // At column zero, even an append can change how a continuation joins.
        if point.column.0 != 0
            && point.column.0 >= end
            && !redraw
            && prior.is_none()
            && output.can_skip_append(row)
        {
            return flags;
        }
        let mut completed = Flags::empty();
        let mut changed = false;
        for (i, c) in (point.column.0..).zip(text) {
            if i >= end && changed {
                break;
            }
            let pending = prior.take();
            let old = pending
                .as_ref()
                .map_or(&self.raw[point.line][Column(i)], |r| &r.cell);
            // Only the last scalar in an ASCII run can still receive marks.
            let marks = if i + 1 == past {
                old.zerowidth().unwrap_or_default()
            } else {
                &[]
            };
            let mut expected = flags;
            if !marks.is_empty() && flags.contains(Flags::GRAPHEME) && i + 1 < self.columns {
                expected.set(Flags::WIDE_CHAR, old.flags.contains(Flags::WIDE_CHAR));
            }
            // A leading spacer is temporary when the next row already starts wide.
            if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                expected &= old.flags;
            }
            // A wide glyph carries the wrap on its spacer.
            let trailing = (expected.contains(Flags::WIDE_CHAR) && pending.is_none())
                .then(|| &self.raw[point.line][Column(i + 1)]);
            let wrapped = trailing.unwrap_or(old).flags.contains(Flags::WRAPLINE);
            let same = old.matches_output(c, marks, expected | (old.flags & Flags::WRAPLINE))
                && trailing.is_none_or(|cell| {
                    cell.matches_output(
                        ' ',
                        &[],
                        Flags::WIDE_CHAR_SPACER | (cell.flags & Flags::WRAPLINE),
                    )
                });
            if same && marks.is_empty() && !wrapped {
                completed |= old.flags & Flags::COMPLETED_OUTPUT;
                continue;
            }
            let spacer = old.flags.contains(Flags::WIDE_CHAR_SPACER);
            // A change at the start of a continuation must survive a join.
            let continuation =
                i == 0 && row > self.history_origin && self.row_end(point.line - 1i32).wraps;
            let edit = (c == ' ' || continuation || spacer)
                && !flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
            // A narrow base at the edge can widen and restore a wrapped spacer.
            if same
                || wrapped
                    && i + 1 == self.columns
                    && i + 1 == past
                    && flags.contains(Flags::GRAPHEME)
                    && old.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                // VS15 can narrow a wide base after its spacer displaced the next cell.
                let mut next = if flags.contains(Flags::WIDE_CHAR)
                    && !expected.contains(Flags::WIDE_CHAR)
                {
                    let mut next = self.raw[point.line][Column(i + 1)].clone();
                    // The displaced glyph loses its spacer before it can be repainted.
                    if next.flags.contains(Flags::WIDE_CHAR) && i + 2 < self.columns {
                        next.flags |= self.raw[point.line][Column(i + 2)].flags & Flags::WRAPLINE;
                    }
                    (!next.is_output_blank()).then_some(next)
                } else if wrapped && expected.contains(Flags::WIDE_CHAR) {
                    Some(Cell {
                        flags: Flags::WIDE_CHAR_SPACER
                            | Flags::WRAPLINE
                            | (old.flags & Flags::COMPLETED_OUTPUT),
                        ..Cell::default()
                    })
                } else {
                    pending.as_ref().and_then(|prior| prior.next.clone())
                };
                let mut background = pending
                    .as_ref()
                    .map_or([PreviousRow::UNTRACKED; 3], |prior| prior.background);
                let (column, mut cell) = if marks.is_empty()
                    && let Some(spacer) = next.take()
                {
                    background = [background[1], background[2], PreviousRow::UNTRACKED];
                    (Column(i + 1), spacer)
                } else {
                    let mut cell = old.clone();
                    if cell.flags.contains(Flags::WIDE_CHAR) {
                        cell.flags.remove(Flags::WRAPLINE);
                    }
                    (Column(i), cell)
                };
                cell.flags |= flags & Flags::LEADING_WIDE_CHAR_SPACER;
                let written = if column.0 == i { c } else { ' ' };
                let repaint = Repaint {
                    point: Point::new(row, column),
                    overwrite: !cell.matches_text(written, &[]),
                    cell,
                    next,
                    background,
                    displaced: false,
                    // The edit at column zero belongs to the glyph, even if its spacer carries the wrap.
                    edit: edit && column.0 == i,
                    redraw,
                };
                let output = self.output.as_mut().unwrap();
                output.remember(row, &self.raw[point.line]);
                output.repaint = Some(Box::new(repaint));
                continue;
            }
            let overwrite = (i < end || !old.is_output_blank())
                && !flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
            let split_wide = old.flags.contains(Flags::WIDE_CHAR)
                && !flags.contains(Flags::WIDE_CHAR)
                && i + 1 < self.columns;
            // A canceled width change must restore the neighbor seen in the background.
            if let Some(prior) = pending {
                self.output.as_mut().unwrap().repaint = Some(prior);
                self.record_replacement();
            }
            if !changed {
                self.record_write(point.line);
                changed = true;
            }
            if redraw {
                self.output.as_mut().unwrap().redraw(row..row + 1);
                redraw = false;
            }
            let next = (flags.contains(Flags::WIDE_CHAR) && i + 1 < self.columns)
                .then(|| &self.raw[point.line][Column(i + 1)]);
            let split_next = next.is_some_and(|cell| cell.flags.contains(Flags::WIDE_CHAR))
                && i + 2 < self.columns;
            let overwrite_next =
                split_wide || split_next || next.is_some_and(|cell| !cell.matches_text(' ', &[]));
            let split_reply = start.is_some_and(|at| at <= 0) && (split_wide || split_next);
            if edit && !split_reply {
                let start = i.saturating_sub(usize::from(spacer));
                let end = i + 1 + usize::from(overwrite_next) + usize::from(split_next);
                // Replacing the last glyph leaves the wrap unless it writes the last column.
                let wrap = self.row_end(point.line);
                let keep_wrap = wrap.wraps
                    && end + usize::from(wrap.leading_spacer) >= self.columns
                    && i + 1 + usize::from(flags.contains(Flags::WIDE_CHAR)) < self.columns;
                self.record_row_edit(row, start..end, 0, keep_wrap);
            } else {
                let output = self.output.as_mut().unwrap();
                if overwrite {
                    output.overwrite(row, i);
                }
                if overwrite_next {
                    output.overwrite(row, i + 1);
                }
                if split_next {
                    output.overwrite(row, i + 2);
                }
                if split_reply && let Some(old) = output.previous_mut(row) {
                    old.boundary = Some(0);
                    old.joined = 0;
                    // Only a replacement needs the matching prefix after reflow.
                    if c != ' ' {
                        output.overwrite(row, 0);
                    }
                }
                if rewrite && flags.contains(Flags::WIDE_CHAR) {
                    output.save_spacer(row, i + 1);
                }
            }
        }
        if !changed {
            // Repainting an identical prefix does not shorten the reply.
            if let Some(previous) = previous
                && let Some(write) = &mut self.output.as_mut().unwrap().rewrite
            {
                write.end = write.end.max(previous.end);
            }
            self.preserve_reflow(flags.contains(Flags::WIDE_CHAR));
        }
        flags | completed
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
        if self.tracks_output() {
            self.record_write(index);
        }
        self.row_mut_unobserved(index)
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
