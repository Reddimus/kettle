//! Map the output a reader has seen through row and column edits and reflow.

use std::borrow::Borrow;
use std::collections::VecDeque;
use std::mem;
use std::ops::{ControlFlow, Range};

use super::cold::codec::{K_NARROW, K_WIDE};
use super::cold::shape::Shape;
use super::{Dimensions, Grid, GridCell, OUTPUT_READ_ROWS, Rewrite, Row, RowEnd};
use crate::index::{Column, Line};
use crate::term::cell::{Cell, Flags, count_scanned};

/// A read-only view of the grid and its saved output.
pub struct OutputSnapshot<'a>(pub(crate) &'a mut Grid<Cell>);

impl OutputSnapshot<'_> {
    /// The active grid, including any grapheme still in progress.
    pub fn grid(&self) -> &Grid<Cell> {
        self.0
    }

    /// Read the saved prefixes in their current layout and replace them for the next read.
    /// An unfocused read establishes a new baseline, including rows outside the saved window.
    pub fn read<R>(
        self,
        focused: bool,
        blank: u64,
        capture: fn(&Row<Cell>) -> PreviousRow,
        read: impl FnOnce(&Grid<Cell>, &mut ObservedOutput) -> R,
    ) -> R {
        let grid = self.0;
        let mut output = grid.output.take().unwrap_or_default();
        output.apply();
        let reader = grid.cursor_row();
        let column = grid.cursor.point.column.0 + usize::from(grid.cursor.input_needs_wrap);
        let top = grid.document_row(Line(0));
        let end = top + grid.screen_lines() as u64;
        let keep = |row: u64, edge, output: &mut ObservedOutput| {
            let line = Line((row as i64 - top as i64) as i32);
            grid.with_row(line, |cells| output.keep_edit(row, cells, edge));
        };
        // Once the cursor moves on, read the unread rows that a scroll left above.
        if focused
            && reader > output.reader
            && let Some(i) = output.above.iter().position(|old| old.crossed)
        {
            let last = output.saved_rows().end.min(end);
            let mut rows = output.above.split_off(i);
            output.reader -= rows.len() as u64;
            rows.append(&mut output.rows);
            output.rows = rows;
            // Keep edits past the end of the window before dropping its last rows.
            let edge = output.saved_rows().end;
            for row in edge.max(grid.history_origin)..last {
                keep(row, edge, &mut output);
            }
            output.rows.truncate(OUTPUT_READ_ROWS);
        }
        let moved = output
            .rewrite
            .is_some_and(|write| write.row != reader || column > write.next as usize);
        // Text pushed down by a redraw of an earlier row is an edit in place.
        let redrawn =
            reader > grid.history_origin && grid.row_end(grid.cursor.point.line - 1).wraps;
        if focused
            && !output.save_other_reply(reader)
            && (reader > output.reader && output.wrapped_reply(reader).is_some()
                || moved && (!redrawn || output.continues_reply(reader)))
        {
            // A refresh replaces the preceding row with the text just read.
            output.save_reply(reader, None);
        }
        if !focused || moved {
            output.rewrite = None;
        }
        let edge = reader + OUTPUT_READ_ROWS as u64;
        let mut exposed = end;
        // A cursor jump can leave an unfinished edit on either side of the next window.
        if focused && output.capture.is_some() && (reader != output.reader || end > edge) {
            let saved = output.saved_rows();
            let top = reader.saturating_sub(OUTPUT_READ_ROWS as u64);
            // Eviction can affect rows entering the window as well as those leaving it.
            let lower = edge.min(saved.end);
            for row in saved.start.max(grid.history_origin)..top.min(output.reader) {
                if output.distant_full() {
                    break;
                }
                keep(row, lower, &mut output);
            }
            for row in edge.max(saved.start)..end.min(saved.end) {
                keep(row, lower, &mut output);
            }
            if !output.bottom_capped {
                exposed = edge.max(saved.end).max(output.bottom);
            }
        }
        output.blank = blank;
        output.capture = Some(capture);
        // A reflow needs a full comparison even without new writes.
        if output.reflowed {
            output.changes.clear();
            output.changes.push(0..u64::MAX);
            output.reflowed = false;
        }
        output.settle();
        let result = read(grid, &mut output);
        output.reader = reader;
        output
            .evicted
            .refresh(top..end, if focused { edge } else { end });
        // A full scroll can expose new rows even if the cursor returns to the reader.
        for row in exposed..end {
            keep(row, edge, &mut output);
        }
        output.bottom_capped &= focused && end > edge;
        output.bottom = if output.bottom_capped {
            output.bottom.min(end)
        } else if end > edge {
            end
        } else if !output.rows.is_empty() {
            reader + output.rows.len() as u64
        } else {
            0
        };
        output.changes.clear();
        output.archived.clear();
        grid.output = Some(output);
        result
    }
}

/// Source of a row's saved text after scrolls and column edits.
#[derive(Clone, Debug, Default)]
struct OutputRow {
    source: u64,
    crossed: bool,
    keep_wrap: bool,
    keep: usize,
    edited: usize,
    columns: VecDeque<(u64, usize)>,
}

impl OutputRow {
    const BLANK: (u64, usize) = (u64::MAX, usize::MAX);

    // Only edited columns need an explicit mapping. Unchanged cells
    // before and after them still belong to this row.
    fn edit(&mut self, columns: Range<usize>) -> Range<usize> {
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
        columns.start - self.edited..columns.end - self.edited
    }

    /// Follow a pending row that a line deletion moved above the reader.
    fn reader_row(first: u64, rows: &VecDeque<Self>, mark: u64) -> u64 {
        (first..mark)
            .zip(rows)
            .find(|(_, origin)| origin.source == mark && origin.keep != 0)
            .map_or(mark, |(row, _)| row)
    }

    fn shift(&mut self, mut cols: Range<usize>, shift: i32) {
        let end = match self.columns.len() {
            0 => 0,
            len => self.edited + len,
        };
        // Columns from here on are already blank. Only an insertion can move text into them.
        let blank = self.keep.max(end);
        if blank <= cols.start {
            return;
        }
        cols.end = cols.end.min(blank.saturating_add(shift.max(0) as usize));
        let range = self.edit(cols);
        if shift == 0 {
            // Backward erases can prepend one cell at a time, even after a scroll.
            for cell in self.columns.range_mut(range) {
                *cell = Self::BLANK;
            }
            return;
        }
        let cells = &mut self.columns.make_contiguous()[range];
        let count = (shift.unsigned_abs() as usize).min(cells.len());
        if shift > 0 {
            cells.rotate_right(count);
            cells[..count].fill(OutputRow::BLANK);
        } else {
            cells.rotate_left(count);
            let from = cells.len() - count;
            cells[from..].fill(OutputRow::BLANK);
        }
    }

    fn unchanged(source: u64) -> Self {
        Self {
            source,
            crossed: false,
            keep_wrap: false,
            keep: usize::MAX,
            edited: usize::MAX,
            columns: VecDeque::new(),
        }
    }
}

/// Fingerprints of a row the reader has already observed.
#[derive(Clone, Debug)]
pub struct PreviousRow {
    pub hashes: Vec<u64>,
    /// Blank columns after `hashes`, so a wrap does not write out its whole row before a read.
    pub blanks: u32,
    /// The first edit, which can follow a prefix joined by a resize.
    pub boundary: Option<usize>,
    /// The part already read on preceding rows before they were joined.
    pub joined: usize,
    /// A former wrap on an untouched line, in case a later write targets its continuation.
    pub continuation: u32,
    /// The earliest edited column, or `u32::MAX`. A saved blank can also be an original space.
    pub edit_start: u32,
    /// A short reply can leave the end of an old continuation on screen.
    pub reply_end: u32,
    /// A rectangle stops at the margin without starting a reply on the next row.
    pub margin_stop: bool,
    /// This reply wrapped at a margin inside the row, to the margin on the next row.
    pub margin_wrap: bool,
    /// This reply continued from such a wrap, at the column in `joined`.
    pub margin_start: bool,
    /// The writer continued this reply after the wrap.
    pub continues_reply: bool,
    pub wrapped: bool,
    /// A rewrite still waiting to be read, even after a refresh.
    pub edited: bool,
    /// An unfinished row scrolled above the reader.
    pub crossed: bool,
    /// Only the edit boundary is needed. Unread text takes priority over this row.
    pub margin_only: bool,
}

impl Default for PreviousRow {
    fn default() -> Self {
        Self {
            hashes: Vec::new(),
            blanks: 0,
            boundary: None,
            joined: 0,
            continuation: 0,
            edit_start: u32::MAX,
            reply_end: 0,
            margin_stop: false,
            margin_wrap: false,
            margin_start: false,
            continues_reply: false,
            wrapped: false,
            edited: false,
            crossed: false,
            margin_only: false,
        }
    }
}

impl PreviousRow {
    /// Already observed, but outside the rows retained for comparison.
    pub const UNTRACKED: u64 = 0;
    /// The second cell of a wide glyph, dropped by one-column reflow.
    pub const WIDE_SPACER: u64 = 1;

    /// Whether this row's reply runs on to the next row.
    pub fn wraps_reply(&self) -> bool {
        !self.margin_stop
            && self.reply_end != 0
            && (self.margin_wrap || self.wrapped && self.reply_end as usize == self.len())
    }

    /// Whether this reply reaches a margin inside the row.
    pub fn has_margin(&self) -> bool {
        self.margin_wrap || self.margin_start
    }

    fn len(&self) -> usize {
        self.hashes.len() + self.blanks as usize
    }

    fn resize(&mut self, len: usize) {
        self.hashes.truncate(len);
        self.blanks = (len - self.hashes.len()) as u32;
    }

    fn write_blanks(&mut self, end: usize, blank: u64) {
        let len = self.len().max(end);
        count_scanned(end.saturating_sub(self.hashes.len()));
        self.hashes.resize(end.max(self.hashes.len()), blank);
        self.resize(len);
    }

    fn clear(&mut self, cols: &Range<usize>, blank: u64) {
        let end = cols.end.min(self.hashes.len());
        self.hashes[cols.start.min(end)..end].fill(blank);
    }

    // Columns left of the margin are not part of a reply that wrapped there.
    fn continue_at(&mut self, margin: usize) {
        self.continues_reply = true;
        self.margin_start = true;
        self.boundary = None;
        self.joined = margin;
        self.resize(self.len().max(margin));
    }

    fn matches_prefix(&self, prefix: &[u64]) -> bool {
        self.hashes.len() >= prefix.len()
            && self
                .hashes
                .iter()
                .zip(prefix)
                .all(|(&new, &old)| old == Self::UNTRACKED || new == old)
    }

    fn remap(origin: &OutputRow, first: u64, saved: &mut VecDeque<Self>, blank: u64) -> Self {
        let index = |row: u64| usize::try_from(row.checked_sub(first)?).ok();
        let prior = index(origin.source).and_then(|i| saved.get_mut(i));
        let erase_only = origin.edited == usize::MAX;
        if erase_only && origin.keep == usize::MAX {
            return prior.map(mem::take).unwrap_or_default();
        }
        // Another row can still need the erased suffix after a margin scroll.
        let mut row = Self::default();
        if let Some(old) = prior.filter(|_| erase_only || origin.keep != 0) {
            row.hashes = old.hashes[..origin.keep.min(old.hashes.len())].to_vec();
            row.resize(origin.keep.min(old.len()));
            row.joined = old.joined.min(origin.keep);
            row.edited = old.edited;
            row.edit_start = old.edit_start.min(origin.keep as u32);
            row.crossed = old.crossed;
            if origin.keep != 0 {
                row.continues_reply = old.continues_reply;
                row.margin_start = old.margin_start;
                row.margin_wrap = old.margin_wrap && origin.keep >= old.reply_end as usize;
                row.reply_end = old.reply_end.min(origin.keep as u32);
            }
            row.boundary = if erase_only {
                old.erase_boundary(origin.keep)
            } else {
                old.boundary
            };
            let len = row.len();
            row.wrapped = old.wrapped
                && origin.keep == usize::MAX
                && (origin.keep_wrap
                    || len == 1 && origin.edited == 0
                    || origin.edited + origin.columns.len() < len
                    || origin.columns.back() == Some(&(origin.source, len.saturating_sub(1))));
            row.margin_stop = old.margin_stop && row.wrapped;
        }
        if erase_only {
            return row;
        }
        let lookup = |&(row, col): &(u64, usize)| {
            let old = saved.get(index(row)?)?;
            (col < old.len()).then(|| old.hashes.get(col).copied().unwrap_or(blank))
        };
        for (i, source) in (origin.edited..).zip(&origin.columns) {
            if let Some(hash) = lookup(source) {
                row.write_blanks(i + 1, blank);
                row.hashes[i] = hash;
            } else if let Some(hash) = row.hashes.get_mut(i) {
                *hash = blank;
            }
        }
        if origin.keep_wrap {
            row.edit_margin(origin.edited, origin.edited + origin.columns.len());
        }
        row.edited_from(origin.edited, blank);
        row
    }

    // A rectangle can replace the spacer before a wide wrap. Keep its
    // column, and stop before the continuation if a resize joins it.
    fn edit_margin(&mut self, from: usize, end: usize) {
        if self.wrapped && end >= self.len() {
            self.resize(end);
            // A reply from the row above or an earlier edit can start before the rectangle.
            let edited = self.edited && (self.edit_start as usize) < from;
            if !self.continues_reply && !edited {
                self.joined = self.boundary.unwrap_or(from);
            }
            self.joined = self.joined.min(from);
            self.reply_end = end as u32;
            self.margin_stop = true;
        } else if self.wrapped
            && self.continues_reply
            && (from..end).contains(&(self.reply_end as usize))
        {
            // Erasing across the reply end edits the interior of this wrapped row.
            self.reply_end = self.len() as u32;
        }
    }

    fn erase_boundary(&self, keep: usize) -> Option<usize> {
        if self.continues_reply && keep != 0 && self.boundary.is_none() {
            return None;
        }
        self.boundary
            .or((keep < self.len() || self.wrapped).then_some(keep))
            .map(|at| at.min(keep))
    }

    fn erase_suffix(&mut self, keep: usize) {
        self.boundary = self.erase_boundary(keep);
        self.resize(self.len().min(keep));
        self.edit_start = self.edit_start.min(keep as u32);
        self.joined = self.joined.min(keep);
        self.wrapped = false;
        self.margin_stop = false;
        self.margin_wrap &= keep >= self.reply_end as usize;
        self.margin_start &= keep != 0;
        self.continues_reply &= keep != 0;
        self.reply_end = self.reply_end.min(keep as u32);
    }

    fn collapse_wide(&mut self, blank: u64) {
        let mut kept = 0;
        for i in 0..self.hashes.len() {
            let hash = self.hashes[i];
            if hash == Self::WIDE_SPACER && kept > 0 {
                self.hashes[kept - 1] = blank;
                let shift = |at: usize| at - usize::from(at > kept);
                self.boundary = self.boundary.map(shift);
                self.joined = shift(self.joined);
                self.continuation = shift(self.continuation as usize) as u32;
                self.edit_start = shift(self.edit_start as usize) as u32;
                self.reply_end = shift(self.reply_end as usize) as u32;
            } else {
                self.hashes[kept] = hash;
                kept += 1;
            }
        }
        self.hashes.truncate(kept);
    }

    fn truncate(&mut self, cells: usize) {
        if cells == 0 {
            self.edited = false;
            self.crossed = false;
        }
        self.wrapped &= cells != 0 && cells >= self.hashes.len();
        self.hashes.truncate(cells);
        let len = self.hashes.len();
        self.joined = self.joined.min(len);
        self.continuation = self.continuation.min(len as u32);
        self.boundary = self.boundary.map(|at| at.min(len));
        self.reply_end = self.reply_end.min(cells as u32);
    }

    /// Keep the earliest change after trimming an erased suffix.
    pub fn edited_from(&mut self, from: usize, blank: u64) {
        // Text left of a margin is not part of the reply that wrapped there.
        let margin = if self.has_margin() {
            self.boundary.unwrap_or(self.joined)
        } else {
            0
        };
        if !self.wrapped {
            let margin = margin.min(self.len());
            let mut text = self.hashes.iter().skip(margin);
            let len = margin + text.rposition(|hash| *hash != blank).map_or(0, |at| at + 1);
            count_scanned(self.hashes.len().saturating_sub(len));
            self.resize(len);
        }
        self.edit_start = self.edit_start.min(from as u32);
        let from = from.max(margin);
        let at = self.boundary.unwrap_or(from).min(from).min(self.len());
        // Only a full line erase leaves a boundary without a prefix.
        if !self.continues_reply || self.boundary.is_some() {
            self.boundary = (self.len() != 0).then_some(at);
        }
        self.joined = self.joined.min(at);
    }
}

#[derive(Clone, Debug)]
enum OutputChange {
    // A letter after a space flushes the edit. Keep the first run inline.
    Blanks(u64, Range<usize>, Vec<Range<usize>>, bool),
    Erase(u64, usize),
    Rows(u64, VecDeque<OutputRow>),
    Reflow {
        revision: u64,
        reprinted: bool,
        from: u64,
        row: u64,
        origin: u64,
        starts: Vec<u64>,
        columns: usize,
        ends: Vec<RowEnd>,
        skipped_cells: usize,
        has_more: bool,
        below: Vec<(u64, PreviousRow)>,
        edits: Vec<Range<u64>>,
    },
}

// A distant edit can lose its prefix without making the gaps around it unread.
// Allocate one bit per row only when a prefix is evicted.
#[derive(Clone, Debug, Default)]
struct Evicted {
    view: Range<u64>,
    bits: Vec<u64>,
    // Narrowing can push an edit farther into history than the bitmap reaches.
    dropped_before: u64,
}

impl Evicted {
    fn contains(&self, row: u64) -> bool {
        self.view.contains(&row) && !self.bits.is_empty() && {
            let i = (row - self.view.start) as usize;
            self.bits[i / 64] & (1 << (i % 64)) != 0
        }
    }

    fn insert(&mut self, row: u64) {
        if row < self.view.start {
            self.dropped_before = self.dropped_before.max(row + 1);
            return;
        }
        if row >= self.view.end {
            return;
        }
        if self.bits.is_empty() {
            let height = (self.view.end - self.view.start) as usize;
            self.bits.resize(height.div_ceil(64), 0);
        }
        let i = (row - self.view.start) as usize;
        self.bits[i / 64] |= 1 << (i % 64);
    }

    fn refresh(&mut self, view: Range<u64>, edge: u64) {
        if edge >= view.end || self.dropped_before <= edge {
            self.dropped_before = 0;
        }
        if edge >= view.end || self.bits.is_empty() {
            self.view = view;
            self.bits = Vec::new();
        } else if self.view != view {
            self.remap(view, |rows| rows.start >= edge);
        } else {
            let i = (edge - view.start) as usize;
            self.bits[..i / 64].fill(0);
            self.bits[i / 64] &= u64::MAX << (i % 64);
        }
    }

    fn remap(&mut self, view: Range<u64>, map: impl Fn(&mut Range<u64>) -> bool) {
        let old = mem::replace(&mut self.view, view);
        let mut filled = self.view.start;
        for (i, mut word) in mem::take(&mut self.bits).into_iter().enumerate() {
            while word != 0 {
                let row = old.start + (i * 64) as u64 + u64::from(word.trailing_zeros());
                word &= word - 1;
                let mut rows = row..row + 1;
                if map(&mut rows) {
                    if rows.start < self.view.start {
                        self.dropped_before =
                            self.dropped_before.max(rows.end.min(self.view.start));
                    }
                    // Several fragments can reflow into the same logical line.
                    for at in rows.start.max(filled)..rows.end.min(self.view.end) {
                        self.insert(at);
                    }
                    filled = filled.max(rows.end);
                }
            }
        }
    }
}

// Columns with text on the last line measured. Most lines are measured once, so only
// another check of the same line fills the bits that save rescanning it.
#[derive(Clone, Debug, Default)]
struct MeasuredLine {
    revision: u64,
    line: Line,
    // One bit per column.
    bits: Vec<u64>,
    // One bit per word above.
    summary: Vec<u64>,
}

impl MeasuredLine {
    fn set(&mut self, start: Column, text: impl Iterator<Item = bool>) {
        let set = |words: &mut [u64], at: usize, on: bool| {
            let bit = 1 << (at % 64);
            if on {
                words[at / 64] |= bit;
            } else {
                words[at / 64] &= !bit;
            }
        };
        for (at, text) in (start.0..).zip(text) {
            set(&mut self.bits, at, text);
            set(&mut self.summary, at / 64, self.bits[at / 64] != 0);
        }
    }

    fn last_before(&self, end: usize) -> Option<usize> {
        // Only the word with `end` in it can have bits past the end.
        let partial = |words: &[u64], end: usize| {
            let word = words.get(end / 64)? & !(u64::MAX << (end % 64));
            (word != 0).then(|| end / 64 * 64 + word.ilog2() as usize)
        };
        partial(&self.bits, end).or_else(|| {
            let word = partial(&self.summary, end / 64).or_else(|| {
                let i = self.summary[..end / 64 / 64]
                    .iter()
                    .rposition(|&w| w != 0)?;
                Some(i * 64 + self.summary[i].ilog2() as usize)
            })?;
            Some(word * 64 + self.bits[word].ilog2() as usize)
        })
    }
}

// What an edit can need to find on a line.
#[derive(Clone, Copy)]
pub(super) enum TextKind {
    Any,
    Output,
    Glyph,
}

// A wrap checks both of its rows, so each kind keeps its own line.
#[derive(Clone, Debug, Default)]
pub(super) struct TextColumns([MeasuredLine; 3]);

type OutputCheck<'a> = &'a dyn Fn(&mut TextColumns) -> bool;

impl TextColumns {
    const KINDS: [fn(&Cell) -> bool; 3] = [Cell::has_text, Cell::has_output, Cell::has_glyph];

    // `cells` are the only change between two revisions. Any edit that does not come
    // through here makes the next check scan its line again.
    fn update<C: Borrow<Cell>>(
        &mut self,
        line: Line,
        revisions: Range<u64>,
        start: Column,
        cells: impl Iterator<Item = C> + Clone,
    ) {
        for (measured, kind) in self.0.iter_mut().zip(Self::KINDS) {
            if measured.revision == revisions.start {
                measured.revision = revisions.end;
                if measured.line == line && !measured.bits.is_empty() {
                    measured.set(start, cells.clone().map(|cell| kind(cell.borrow())));
                }
            }
        }
    }

    fn knows(&self, kind: TextKind, line: Line, revision: u64) -> bool {
        let measured = &self.0[kind as usize];
        (measured.line, measured.revision) == (line, revision)
    }

    pub(super) fn last(
        &mut self,
        kind: TextKind,
        line: Line,
        revision: u64,
        row: &Row<Cell>,
        end: usize,
    ) -> Option<usize> {
        let known = self.knows(kind, line, revision);
        let measured = &mut self.0[kind as usize];
        let text = row.matching(Self::KINDS[kind as usize]);
        if !known {
            measured.line = line;
            measured.revision = revision;
            measured.bits.clear();
            return text.take(end).rposition(|text| text);
        }
        if measured.bits.is_empty() {
            let words = row.len().div_ceil(64);
            measured.bits.resize(words, 0);
            measured.summary.clear();
            measured.summary.resize(words.div_ceil(64), 0);
            measured.set(Column(0), text);
        }
        measured.last_before(end)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Wrap<'a> {
    // The end of the row's text, without the padding before a wide character.
    pub end: usize,
    // The last column before that with more than blanks.
    pub last: Option<usize>,
    // Whether the margins are narrower than the row.
    pub partial: bool,
    pub output_below: OutputCheck<'a>,
}

/// Saved row prefixes in the grid's current layout.
#[derive(Clone, Debug, Default)]
pub struct ObservedOutput<T = Cell> {
    capture: Option<fn(&Row<T>) -> PreviousRow>,
    pub distant: VecDeque<(u64, PreviousRow)>,
    evicted: Evicted,
    pub reader: u64,
    pub bottom: u64,
    pub above: VecDeque<PreviousRow>,
    pub rows: VecDeque<PreviousRow>,
    pub archived: Vec<Range<u64>>,
    pub(super) redraws: Vec<Range<u64>>,
    changes: Vec<Range<u64>>,
    replacements: Vec<(u64, PreviousRow)>,
    replacement_shape: Shape,
    replacement_glyphs: u32,
    pub(super) repaint: Option<Box<super::Repaint>>,
    pub(super) displaced_blank: bool,
    pub(super) rewrite: Option<Rewrite>,
    pub(super) measured: TextColumns,
    // Rows past a discarded command must stay unread across refreshes.
    bottom_capped: bool,
    reflowed: bool,
    blank: u64,
    pending: Option<OutputChange>,
}

pub(super) fn merge_range(ranges: &mut Vec<Range<u64>>, rows: Range<u64>) {
    let index = ranges.partition_point(|range| range.start < rows.start);
    ranges.insert(index, rows);
    ranges.dedup_by(|next, previous| {
        if previous.end < next.start {
            return false;
        }
        previous.end = previous.end.max(next.end);
        true
    });
}

impl Grid<Cell> {
    // The caller writes these cells next, advancing the revision once. Any other
    // mutation (including wide-cell repairs) makes the next edit rescan the line.
    pub(crate) fn printing(
        &mut self,
        line: Line,
        start: Column,
        cells: impl Iterator<Item = Cell> + Clone,
    ) {
        let revision = self.revision.0;
        let measured = &mut self.output.as_mut().unwrap().measured;
        measured.update(line, revision..revision.wrapping_add(1), start, cells);
    }

    // The line's text has changed only in `columns` since revision `before`.
    #[cold]
    pub(crate) fn text_changed(&mut self, line: Line, columns: Range<Column>, before: u64) {
        let start = columns.start;
        let cells = self.raw[line][columns].iter();
        let measured = &mut self.output.as_mut().unwrap().measured;
        measured.update(line, before..self.revision.0, start, cells);
    }

    #[cold]
    pub(crate) fn edited_length(&mut self, line: Line, edit: Range<Column>) -> Column {
        let (row, revision) = (&self.raw[line], self.revision.0);
        if self.row_end(line).wraps {
            return row.output_length();
        }
        let measured = &mut self.output.as_mut().unwrap().measured;
        // Text in the edited columns is enough to tell this from an erased tail.
        if !measured.knows(TextKind::Any, line, revision)
            && let Some(i) = row[edit.clone()].iter().rposition(Cell::has_text)
        {
            return row.output_end(edit.start + i + 1);
        }
        let last = measured.last(TextKind::Any, line, revision, row, row.len());
        row.output_end(Column(last.map_or(0, |at| at + 1)))
    }
}

impl<T> ObservedOutput<T> {
    fn distant_index(&self, row: u64) -> Option<usize> {
        self.distant.iter().rposition(|(at, _)| *at == row)
    }

    fn distant_full(&self) -> bool {
        self.distant.len() == OUTPUT_READ_ROWS
            && self.distant.iter().all(|(_, saved)| !saved.margin_only)
    }

    /// Look up a previously observed row on either side of the reader.
    pub fn previous(&self, row: u64) -> Option<&PreviousRow> {
        if let Some(i) = self.distant_index(row) {
            return Some(&self.distant[i].1);
        }
        if row < self.reader {
            let distance = (self.reader - row) as usize;
            self.above.get(self.above.len().checked_sub(distance)?)
        } else {
            self.rows.get((row - self.reader) as usize)
        }
    }

    /// Return the saved row after applying any pending layout changes.
    pub fn previous_mut(&mut self, row: u64) -> Option<&mut PreviousRow> {
        self.apply();
        self.saved_mut(row)
    }

    fn saved_mut(&mut self, row: u64) -> Option<&mut PreviousRow> {
        if let Some(i) = self.distant_index(row) {
            Some(&mut self.distant[i].1)
        } else if row < self.reader {
            self.above
                .iter_mut()
                .rev()
                .nth((self.reader - row - 1) as usize)
        } else {
            self.rows.get_mut((row - self.reader) as usize)
        }
    }

    // A second write can restore the original word before the next read.
    // Unlike an erase, a replacement does not split the word at this column.
    pub(super) fn overwrite(&mut self, row: u64, column: usize) {
        let blank = self.blank;
        let rewrite = self
            .rewrite
            .is_some_and(|write| write.row == row && write.start <= 0);
        if let Some(old) = self.previous_mut(row)
            && column < old.len()
        {
            if old.boundary.is_none() {
                old.joined = if rewrite {
                    0
                } else {
                    old.joined.max(old.continuation as usize)
                };
            }
            old.continuation = 0;
            old.clear(&(column..column + 1), blank);
            old.edited = true;
            old.edit_start = old.edit_start.min(column as u32);
        }
    }

    // One-column reflow drops the second cell of a new wide glyph.
    pub(super) fn save_spacer(&mut self, row: u64, column: usize) {
        let blank = self.blank;
        if let Some(old) = self.previous_mut(row)
            && column < old.len()
        {
            old.write_blanks(column + 1, blank);
            old.hashes[column] = PreviousRow::WIDE_SPACER;
        }
    }

    fn set_previous(&mut self, row: u64, old: PreviousRow) {
        if row < self.reader {
            let i = self.above.len() - (self.reader - row) as usize;
            self.above[i] = old;
        } else {
            let i = (row - self.reader) as usize;
            if self.rows.len() <= i {
                self.rows.resize_with(i + 1, PreviousRow::default);
            }
            self.rows[i] = old;
        }
    }

    // A replacement can advance the reader within its logical line. Until
    // it settles, the first retained wrap is a lower bound on the reader.
    fn saved_above(&self) -> Range<u64> {
        match &self.pending {
            Some(OutputChange::Reflow { from, row, .. }) => *from..(*row).max(*from),
            _ => self.reader.saturating_sub(self.above.len() as u64)..self.reader,
        }
    }

    pub(super) fn saved_rows(&self) -> Range<u64> {
        let above = self.saved_above();
        above.start..above.end + OUTPUT_READ_ROWS as u64
    }

    fn distant_row(&self, row: u64) -> bool {
        let saved = self.saved_rows();
        row < saved.start || row >= saved.end && self.untouched(row)
    }

    // A scroll or shrink can move unread edits into history before the
    // next read. Keep at most two screens or the previous span on shrink.
    pub(super) fn remap_evicted(
        &mut self,
        mut view: Range<u64>,
        map: impl Fn(&mut Range<u64>) -> bool,
    ) {
        let limit = (2 * (view.end - view.start)).max(self.tracked_rows());
        view.start = view.start.min(self.reader);
        view.end = view.end.min(self.bottom).max(view.start);
        view.start = view.start.max(view.end.saturating_sub(limit));
        self.evicted.remap(view, map);
    }

    /// Number of rows that can still hold edits from the previous viewport.
    pub fn tracked_rows(&self) -> u64 {
        self.evicted.view.end - self.evicted.view.start
    }

    /// Only distant edits can be unread between the saved rows and the eviction bitmap.
    pub fn reflow_gap(&self, rows: Range<u64>) -> Range<u64> {
        let start = rows
            .start
            .max(self.reader + OUTPUT_READ_ROWS as u64)
            .max(self.evicted.dropped_before);
        let mut end = rows.end.min(self.bottom);
        if !self.evicted.bits.is_empty() {
            end = end.min(self.evicted.view.start);
        }
        start.min(end)..end
    }

    /// Whether a distant row without a saved prefix is still untouched.
    pub fn untouched(&self, row: u64) -> bool {
        row >= self.evicted.dropped_before && row < self.bottom && !self.evicted.contains(row)
    }

    // Save a distant row on its first edit, before a cursor jump can bring it into view.
    pub(super) fn remember(&mut self, row: u64, cells: &Row<T>) {
        if !self.replacements.is_empty() {
            // These rows stay in the window even if the reader advances.
            let reader = self.saved_above().end;
            if (reader..reader + OUTPUT_READ_ROWS as u64).contains(&row) {
                return;
            }
            self.apply();
        }
        if !self.distant_row(row) {
            return;
        }
        if let Some(i) = self.distant_index(row) {
            self.distant[i].1.margin_only = false;
            return;
        }
        self.save_distant(row, self.capture.unwrap()(cells), self.saved_rows().end);
    }

    fn keep_edit(&mut self, row: u64, cells: &Row<T>, edge: u64)
    where
        T: GridCell,
    {
        if self.distant_index(row).is_some() {
            return;
        }
        let blank = PreviousRow::default();
        let old = self.previous(row).unwrap_or(&blank);
        let current = self.capture.unwrap()(cells);
        // The last row of a wrapped reply is not marked until the cursor leaves it.
        let continues = old.continues_reply
            || self.rewrite.is_some_and(|write| write.row == row)
                && self.wrapped_reply(row).is_some();
        // A wrapped reply can repeat the letters already on a row. An echoed command
        // can fill the window without adding any output.
        if (current.hashes.len() != old.hashes.len()
            || !current.matches_prefix(&old.hashes)
            || continues
            || old.wraps_reply())
            && cells
                .into_iter()
                .any(|c| !c.is_empty() && !c.flags().contains(Flags::COMMAND_ECHO))
        {
            self.save_distant(row, old.clone(), edge);
        }
    }

    fn save_distant(&mut self, row: u64, old: PreviousRow, edge: u64) {
        if self.distant.len() == OUTPUT_READ_ROWS {
            if let Some(i) = self.distant.iter().position(|(_, saved)| saved.margin_only) {
                self.distant.remove(i);
            } else if old.margin_only {
                return;
            } else {
                let (at, _) = self.distant.pop_front().unwrap();
                if at >= edge {
                    self.evicted.insert(at);
                }
            }
        }
        self.distant.push_back((row, old));
    }

    /// The original grapheme and any neighbor temporarily displaced by its repaint.
    pub fn repaint_cells(&self) -> Option<(usize, &Cell, Option<&Cell>)> {
        let repaint = self.repaint.as_ref()?;
        Some((repaint.point.column.0, &repaint.cell, repaint.next.as_ref()))
    }

    /// Compare against the restored grapheme unless the repaint is canceled.
    pub fn observe_repaint(&mut self, original: &[u64], columns: usize) {
        let repaint = self.repaint.as_mut().unwrap();
        repaint.edit = false;
        repaint.overwrite = false;
        repaint.background.fill(PreviousRow::UNTRACKED);
        repaint.background[..original.len()].copy_from_slice(original);
        self.swap_repaint(columns);
    }

    pub(super) fn cancel_repaint(&mut self, columns: usize) -> Box<super::Repaint> {
        self.swap_repaint(columns);
        self.repaint.take().unwrap()
    }

    fn swap_repaint(&mut self, columns: usize) {
        let repaint = self.repaint.as_mut().unwrap();
        let start = repaint.point.column.0;
        let length = repaint
            .background
            .partition_point(|&hash| hash != PreviousRow::UNTRACKED)
            .min(columns.saturating_sub(start));
        if length == 0 {
            return;
        }
        if self.rows.is_empty() {
            self.rows.push_front(PreviousRow::default());
        }
        let old = &mut self.rows[0];
        let end = start + length;
        old.write_blanks(end.max(old.len()), self.blank);
        old.hashes[start..end].swap_with_slice(&mut repaint.background[..length]);
        if !old.wrapped {
            while old.hashes.last() == Some(&self.blank) {
                old.hashes.pop();
            }
        }
    }

    /// The span that needs comparing on the next read.
    pub fn changed(&self) -> Option<Range<u64>> {
        self.changes
            .iter()
            .cloned()
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
    }

    pub(super) fn can_skip_append(&self, row: u64) -> bool {
        self.changes
            .last()
            .is_some_and(|range| range.contains(&row))
            && !matches!(self.pending, Some(OutputChange::Reflow { .. }))
            && self.replacements.is_empty()
            && !self.distant_row(row)
    }

    // Whether the reader has heard text on this row. A distant row is not saved until
    // its first edit, so what it shows now is what the reader heard.
    fn had_text(&mut self, row: u64, shows_output: impl FnOnce(&mut TextColumns) -> bool) -> bool {
        match self.previous(row) {
            Some(old) => old.len() != 0,
            None => self.distant_row(row) && shows_output(&mut self.measured),
        }
    }

    // Whether `remember` has anything left to save on this row.
    pub(super) fn unsaved(&self, row: u64) -> bool {
        self.distant_row(row)
            && self
                .distant_index(row)
                .is_none_or(|i| self.distant[i].1.margin_only)
    }

    pub(super) fn may_continue(
        &mut self,
        row: u64,
        output_below: impl FnOnce(&mut TextColumns) -> bool,
    ) -> bool {
        self.pending.is_some()
            || self.continues_reply(row)
            || self.had_text(row + 1, output_below)
            || self
                .previous(row)
                .is_some_and(|old| old.joined != 0 || old.continuation != 0)
    }

    fn wrapped_reply(&self, row: u64) -> Option<&PreviousRow> {
        self.previous(row.checked_sub(1)?)
            .filter(|prev| prev.wraps_reply())
    }

    pub(super) fn continues_reply(&self, row: u64) -> bool {
        self.wrapped_reply(row).is_some()
            || self.previous(row).is_some_and(|old| old.continues_reply)
    }

    // A scroll can leave unread rows above the reader.
    fn may_be_unread(&self, row: u64) -> bool {
        row >= self.saved_above().end || self.above.iter().any(|old| old.crossed)
    }

    pub(super) fn save_reply(&mut self, row: u64, wrap: Option<Wrap<'_>>) {
        if let Some(write) = self.rewrite
            && write.row == row
            && (wrap.is_some() && self.may_be_unread(row)
                || !matches!(self.pending, Some(OutputChange::Reflow { .. }))
                || self.above.iter().chain(&self.rows).any(|old| {
                    old.reply_end != 0
                        || old.continues_reply
                        || old.boundary == Some(0) && old.len() != 0
                }))
        {
            self.apply();
            // A resize can leave the cursor on the next row before the reply reaches it.
            let previous = self
                .wrapped_reply(row)
                .filter(|_| wrap.is_some() || write.end != 0);
            let continued = previous.is_some();
            let margin = previous.is_some_and(|prev| prev.margin_wrap);
            let append = previous.is_some_and(|prev| prev.boundary.is_some() && !prev.edited);
            // A rewrite at the reader can run past the last saved row.
            let extend = previous.is_some_and(|prev| {
                row == self.reader + 1 || prev.continues_reply || prev.joined != 0
            });
            let has_next = self.previous(row + 1).is_some();
            let next_text = self.had_text(row + 1, |text| {
                wrap.is_some_and(|wrap| (wrap.output_below)(text))
            });
            // Blank rows at the end are not saved. A wrap onto a distant row can start on one,
            // and a wrap between margins can start or continue on one.
            let partial = margin || wrap.is_some_and(|wrap| wrap.partial);
            let count = (row + 1).saturating_sub(self.reader) as usize;
            if (extend || next_text || partial)
                && (self.rows.len() + 1..=OUTPUT_READ_ROWS).contains(&count)
            {
                self.rows.resize_with(count, PreviousRow::default);
            }
            // The next read starts at the first unread row that a scroll left above.
            let reader = self
                .above
                .iter()
                .position(|old| old.crossed)
                .map_or(self.reader, |i| self.reader - (self.above.len() - i) as u64);
            // Blanking a letter at the left margin starts a reply there. So does a margin
            // scroll, but the text it moved is not part of the reply.
            let from = if write.start == write.left as i32 {
                write.left as usize
            } else {
                0
            };
            // Overwriting the last saved cell removes its boundary. A full erase keeps one.
            if let Some(old) = self.previous_mut(row)
                && (row >= reader || old.crossed)
                && (old.boundary == Some(from) && old.len() != 0 && (from == 0 || !old.edited)
                    || wrap.is_some_and(|wrap| {
                        old.edited && old.len() != 0
                            || (next_text
                                || old.boundary.is_none()
                                    && (old.len() == 0 || has_next || partial))
                                && wrap.last.is_some_and(|last| last >= old.len())
                    })
                    || continued
                    || old.continues_reply)
            {
                let end = wrap.map_or(write.end as usize, |wrap| wrap.end);
                // A rewrite can reach the margin even when the old text did not.
                if let Some(Wrap { partial, .. }) = wrap {
                    if !old.continues_reply {
                        old.boundary = Some(if !old.edited {
                            old.boundary.unwrap_or(old.len())
                        } else if partial {
                            write.start.max(0) as usize
                        } else {
                            old.joined
                        });
                    }
                    if !partial {
                        old.resize(end);
                        old.wrapped = true;
                    }
                }
                // A lone replacement at the start of the next line still
                // belongs to that line when a resize joins the two.
                let separate = append && end == 1 && old.boundary == Some(0);
                if continued {
                    old.boundary = None;
                }
                if margin && !old.continues_reply {
                    old.continue_at(write.left as usize);
                }
                old.continues_reply |= extend || continued && old.len() != 0;
                // A rectangle at the margin ends the reply there unless the writer wraps past it.
                if end != 0 && (wrap.is_some() || !old.margin_stop) {
                    // After narrowing, the reply can run past the end of this row.
                    let end = if old.wrapped { end.min(old.len()) } else { end } as u32;
                    old.margin_wrap = wrap.map_or(old.margin_wrap, |wrap| wrap.partial);
                    old.reply_end = if old.continues_reply && (old.wrapped || old.margin_wrap) {
                        old.reply_end.max(end)
                    } else {
                        end
                    };
                    old.margin_stop = false;
                }
                if separate {
                    self.saved_mut(row - 1).unwrap().wrapped = false;
                }
                return;
            }
        }
        self.rewrite = None;
    }

    // Keep a wrapped reply before the cursor leaves it or a scroll moves it.
    pub(super) fn save_continuation(&mut self, row: u64) -> bool {
        if self.rewrite.is_none_or(|write| write.row != row) {
            return false;
        }
        // A pending scroll or resize can hide the wrap. Distant rows have already
        // moved, and applying a resize early can split the reply at that width.
        if self.distant_index(row).is_none()
            && matches!(
                self.pending,
                Some(OutputChange::Rows(..) | OutputChange::Reflow { .. })
            )
            && self
                .above
                .iter()
                .chain(&self.rows)
                .any(|old| old.continues_reply || old.reply_end != 0)
        {
            self.apply();
        }
        let continues = self.continues_reply(row);
        if continues {
            self.save_reply(row, None);
        }
        continues
    }

    // Keep an unfinished reply when the cursor is on another row.
    fn save_other_reply(&mut self, row: u64) -> bool {
        self.rewrite
            .is_some_and(|write| write.row != row && self.save_continuation(write.row))
    }

    // The cursor can return to an unfinished reply after another write or a refresh.
    pub(super) fn resume_rewrite(&mut self, row: u64, column: Column) -> Option<Rewrite> {
        self.save_other_reply(row);
        let current = self.rewrite.filter(|write| write.row == row);
        let unfinished = |old: &PreviousRow| old.reply_end != 0 && !old.margin_stop;
        let moved = matches!(
            self.pending,
            Some(OutputChange::Rows(..) | OutputChange::Reflow { .. })
        );
        if current.is_some()
            || !self.previous(row).is_some_and(unfinished)
                && !(moved && self.above.iter().chain(&self.rows).any(unfinished))
        {
            return current;
        }
        let old = self.previous_mut(row)?;
        if old.margin_stop || old.wraps_reply() {
            return None;
        }
        if column.0 > old.reply_end as usize && !old.continues_reply {
            // Typing past a gap is an edit in place, which reads the whole row.
            old.reply_end = 0;
        }
        (old.reply_end != 0).then_some(Rewrite {
            row,
            next: old.reply_end,
            end: old.reply_end,
            start: old.joined as i32,
            left: 0,
        })
    }

    // Where a write over these columns starts the row's reply. One that wrapped at a
    // margin starts there, so save it before an edit beside it can hide its end.
    pub(super) fn reply_start(&mut self, row: u64, cols: Range<usize>) -> Option<i32> {
        self.save_margin_reply();
        let start = match self.previous(row) {
            Some(old) if old.margin_start => old.joined,
            _ => cols.start,
        };
        cols.contains(&start).then_some(start as i32)
    }

    pub(super) fn save_margin_reply(&mut self) {
        if let Some(write) = self.rewrite
            && self
                .wrapped_reply(write.row)
                .is_some_and(|prev| prev.margin_wrap)
        {
            self.save_continuation(write.row);
        }
    }

    #[cold]
    pub(super) fn complete_through(&mut self, row: u64) {
        // Follow finished rows through a scroll before another can discard them.
        if matches!(self.pending, Some(OutputChange::Rows(..))) {
            self.apply();
        }
        if !self.save_other_reply(row) {
            self.save_reply(row, None);
        }
        if let Some(repaint) = &mut self.repaint
            && row >= repaint.point.line
        {
            repaint.redraw = false;
        }
        self.redraws.retain_mut(|range| {
            range.start = range.start.max(row + 1);
            !range.is_empty()
        });
    }

    pub(super) fn redrawing(&self, row: u64) -> bool {
        self.redraws.iter().any(|range| range.contains(&row))
    }

    // Wraps and scrolls can also bring earlier redraws together.
    pub(super) fn redraw(&mut self, rows: Range<u64>) {
        let ranges = &mut self.redraws;
        merge_range(ranges, rows);
        if ranges.len() > OUTPUT_READ_ROWS {
            let closest = (1..ranges.len())
                .min_by_key(|&i| ranges[i].start - ranges[i - 1].end)
                .unwrap();
            let next = ranges.remove(closest);
            ranges[closest - 1].end = next.end;
        }
    }

    pub(super) fn touch(&mut self, rows: Range<u64>) {
        if let Some(OutputChange::Reflow { reprinted, .. }) = &mut self.pending {
            *reprinted = false;
        }
        // Two edits can straddle an unchanged status line. Keep the gap until a scroll
        // carries it past the reader, subject to the same bound as the saved rows.
        let full = self.changes.len() == OUTPUT_READ_ROWS;
        let reader = if self.replacements.is_empty() {
            self.saved_above().end
        } else {
            u64::MAX
        };
        if let Some(dirty) = self.changes.iter_mut().rev().find(|d| {
            full || d.start <= rows.end && rows.start <= d.end
                || rows.start >= reader && d.start >= reader
        }) {
            dirty.start = dirty.start.min(rows.start);
            dirty.end = dirty.end.max(rows.end);
        } else {
            self.changes.push(rows);
        }
    }

    pub(super) fn mark(&mut self, grid: &Grid<T>, revision: u64) -> u64
    where
        T: GridCell + Default + PartialEq,
    {
        let cursor = grid.cursor_row();
        self.save_other_reply(cursor);
        if self.may_be_unread(cursor) || matches!(self.pending, Some(OutputChange::Rows(..))) {
            self.save_reply(cursor, None);
            // Reflow measures the rest of the reply from the cursor.
            let column =
                grid.cursor.point.column.0 as u32 + u32::from(grid.cursor.input_needs_wrap);
            self.rewrite = self
                .rewrite
                .filter(|write| column <= write.next)
                .map(|write| Rewrite {
                    next: column,
                    ..write
                });
        } else {
            self.rewrite = None;
        }
        let origin = grid.history_origin;
        let top = grid.document_row(Line(0));
        // A wide repaint at column zero can turn the preceding row's
        // leading spacer into a blank, even between two resizes.
        let became_blank = |row: u64| {
            if !(origin..top + grid.screen_lines() as u64).contains(&row) {
                return false;
            }
            let end = grid.row_end(Line((row as i64 - top as i64) as i32));
            end.wraps && !end.leading_spacer
        };
        if let Some(OutputChange::Reflow {
            row,
            origin: before,
            revision: last,
            ..
        }) = &self.pending
            && *last == revision
            && *before == origin
            && *row >= origin
        {
            return *row;
        }
        self.settle();
        self.discard_before(origin);
        let saved = (self.saved_above().start..).zip(self.above.iter_mut().chain(&mut self.rows));
        let distant = self.distant.iter_mut().map(|(row, old)| (*row, old));
        for (row, old) in saved.chain(distant) {
            if old.wrapped && old.hashes.len() + 1 == grid.columns() && became_blank(row) {
                old.hashes.push(self.blank);
            }
        }
        // Only the part of a new wrap joined to the reader's row counts as
        // read. Keep the earlier text until the final width is known.
        self.replacements.clear();
        let line = Line((self.reader as i64 - top as i64) as i32);
        let mut first = line;
        for (i, old) in self.above.iter().rev().enumerate() {
            let at = line - (i + 1);
            if at < grid.topmost_line() || at > grid.bottommost_line() || !grid.row_end(at).wraps {
                break;
            }
            first = at;
            let row = grid.document_row(at);
            if !old.wrapped
                && !old.crossed
                && !self.changes.iter().any(|range| range.contains(&row))
            {
                self.replacements.push((row, PreviousRow::default()));
            }
        }
        // A joined prefix can outgrow the saved rows on the next resize.
        // Keep it as a replacement only while it still matches the screen.
        let mut joined = 0;
        if first == line
            && line <= grid.bottommost_line()
            && let Some(old) = self.rows.front()
            && old.joined > OUTPUT_READ_ROWS
            && old.joined < grid.columns()
            && let Some(prefix) = old.hashes.get(..old.joined)
            && grid.with_row(line, |cells| {
                self.capture.unwrap()(cells).matches_prefix(prefix)
            })
        {
            joined = old.joined;
            self.replacements.push((self.reader, old.clone()));
        }
        // A wide character at the margin can move the reader onto the next
        // row. Keep the prefix shape until the final width is known.
        if !self.replacements.is_empty() {
            let shape = &mut self.replacement_shape;
            shape.clear(grid.columns() as u32);
            self.replacement_glyphs = 0;
            let mut replacements = self.replacements.iter_mut().rev().peekable();
            let end = line + usize::from(joined > 0);
            let _ = grid.visit_rows(first..end, |at, cells| {
                if at != line
                    && let Some((_, current)) =
                        replacements.next_if(|(row, _)| *row == grid.document_row(at))
                {
                    *current = self.capture.unwrap()(cells);
                }
                let width = if at == line { joined } else { grid.columns() };
                for cell in cells.into_iter().take(width) {
                    let flags = cell.flags();
                    let kind = if flags.contains(Flags::WIDE_CHAR) {
                        K_WIDE
                    } else if flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    } else {
                        K_NARROW
                    };
                    shape.push_units(kind, 1);
                    self.replacement_glyphs = self.replacement_glyphs.saturating_add(1);
                }
                ControlFlow::<()>::Continue(())
            });
            if line <= grid.bottommost_line()
                && grid.with_row(line, |cells| {
                    cells[Column(joined)].flags().contains(Flags::WIDE_CHAR)
                })
            {
                shape.mark_wide_end();
            }
        }
        self.reader
    }

    fn discard_before(&mut self, origin: u64) {
        if self.reader < origin {
            self.above.clear();
            self.rows
                .drain(..((origin - self.reader) as usize).min(self.rows.len()));
            self.reader = origin;
        }
    }

    // An earlier reflow still needs both cells at its original width.
    fn collapse_wide(&mut self) {
        for old in self.above.iter_mut().chain(&mut self.rows) {
            old.collapse_wide(self.blank);
        }
        for (_, old) in &mut self.replacements {
            old.collapse_wide(self.blank);
        }
    }

    // A read or a resize compares whole rows, including the blanks that a wrap left out.
    fn settle(&mut self) {
        self.apply();
        let saved = self.above.iter_mut().chain(&mut self.rows);
        for old in saved.chain(self.distant.iter_mut().map(|(_, old)| old)) {
            old.write_blanks(old.len(), self.blank);
        }
    }

    // Coalesce consecutive edits or resizes. Apply one before the other
    // so an erase always addresses the layout it was issued in.
    pub(super) fn apply(&mut self) {
        match self.pending.take() {
            Some(OutputChange::Erase(row, keep)) => {
                if let Some(old) = self.saved_mut(row) {
                    old.erase_suffix(keep);
                    old.continuation = 0;
                    old.margin_only = false;
                }
            }
            Some(OutputChange::Blanks(row, first, rest, keep_wrap)) => {
                let blank = self.blank;
                if let Some(old) = self.saved_mut(row) {
                    let len = old.len();
                    let mut span = first.clone();
                    for cols in std::iter::once(first).chain(rest) {
                        span.start = span.start.min(cols.start);
                        span.end = span.end.max(cols.end);
                        old.clear(&cols, blank);
                    }
                    if keep_wrap {
                        old.edit_margin(span.start, span.end);
                    } else {
                        old.wrapped &= len == 1 && span.start == 0 || span.end < len;
                    }
                    old.continuation = 0;
                    old.margin_stop &= old.wrapped;
                    old.margin_only = false;
                    old.edited_from(span.start, blank);
                }
            }
            Some(OutputChange::Rows(start, rows)) => {
                let first = self.reader.saturating_sub(self.above.len() as u64);
                self.remap_rows(first, start, &rows);
                // A scroll drops the rows past the window after keeping their edits.
                return;
            }
            Some(OutputChange::Reflow {
                from,
                row,
                origin,
                skipped_cells,
                starts,
                columns,
                ends,
                below,
                edits,
                ..
            }) => {
                self.reflow(
                    (self.reader, from.max(row)),
                    &starts,
                    columns,
                    ends.into_iter(),
                    &edits,
                    skipped_cells,
                );
                // Only the reader's own reflow includes a prefix joined from above.
                if self.rows.front().is_some_and(|old| old.joined != 0) {
                    self.distant.retain(|(at, _)| *at != self.reader);
                }
                for (at, previous) in below {
                    if at >= self.reader + self.rows.len() as u64 {
                        self.set_previous(at, previous);
                    }
                }
                self.discard_before(origin);
            }
            None => return,
        }
        self.rows.truncate(OUTPUT_READ_ROWS);
        self.above
            .drain(..self.above.len().saturating_sub(OUTPUT_READ_ROWS));
    }

    fn remap_rows(&mut self, first: u64, start: u64, origins: &VecDeque<OutputRow>) {
        let above = self.above.len();
        let at = (start.saturating_sub(first)) as usize;
        if at >= above + self.rows.len() {
            return;
        }
        self.above.append(&mut self.rows);
        let mapped: Vec<_> = origins
            .iter()
            .skip(first.saturating_sub(start) as usize)
            .map(|origin| {
                let mut old = PreviousRow::remap(origin, first, &mut self.above, self.blank);
                old.crossed |= origin.crossed;
                old
            })
            .collect();
        self.above.resize_with(
            self.above.len().max(at + mapped.len()),
            PreviousRow::default,
        );
        for (dest, old) in self.above.iter_mut().skip(at).zip(mapped) {
            *dest = old;
        }
        self.reader = OutputRow::reader_row(start, origins, self.reader).max(first);
        self.rows = self.above.split_off((self.reader - first) as usize);
    }

    // Reflow can join an already spoken row to the cursor row, or split
    // the old prefix over several rows. New writes can follow before we read.
    fn reflow(
        &mut self,
        (mark, row): (u64, u64),
        starts: &[u64],
        columns: usize,
        ends: impl Iterator<Item = RowEnd>,
        edits: &[Range<u64>],
        mut skipped_cells: usize,
    ) {
        let mut old = std::mem::take(&mut self.above);
        let top = self.reader.saturating_sub(old.len() as u64);
        let reader = starts.partition_point(|&start| start <= self.reader) - 1;
        self.reader = row;
        let skip = starts.partition_point(|&start| start < top).min(reader);
        let mut previous = starts[skip].max(top);
        old.drain(..(previous - top) as usize);
        old.append(&mut self.rows);
        let mut ends = ends.peekable();
        for _ in 0..skip {
            ends.find(|end| !end.wraps);
        }
        let mut saved = Vec::new();
        let mut replacements = mem::take(&mut self.replacements)
            .into_iter()
            .rev()
            .peekable();
        while !old.is_empty() {
            let still_wraps = skipped_cells != 0 || ends.peek().is_some_and(|end| end.wraps);
            let above = previous < starts[reader];
            let mut original = Vec::new();
            let mut column = None;
            let mut joined = 0usize;
            let mut continuation = 0;
            let mut reply = 0..0;
            let mut margin_stop = false;
            let mut margin_start = false;
            let mut continued = false;
            let mut edited = false;
            let mut edits_at = Vec::new();
            let mut crossed = false;
            let mut margin_only = true;
            let mut connected = true;
            while let Some(mut part) = old.pop_front() {
                // A new wrap can overwrite a separate line with its own saved prefix.
                if connected {
                    // A cleared line joined in full is a replacement. When it
                    // still wraps, keep the reader on the original cursor row.
                    let erased_line =
                        saved.is_empty() && part.boundary == Some(0) && part.hashes.is_empty();
                    if let Some((_, current)) = replacements.next_if(|(row, _)| *row == previous)
                        && (!erased_line || still_wraps)
                    {
                        original.extend_from_slice(&saved[original.len()..]);
                        original.extend(part.hashes);
                        original.resize(saved.len() + current.hashes.len(), self.blank);
                        part = current;
                    }
                    margin_start |= part.margin_start;
                    crossed |= part.crossed;
                    margin_only &= part.margin_only;
                    let prior_edit = edited;
                    if !edited && reply.is_empty() {
                        if let Some(at) = part.boundary {
                            column = Some(saved.len() + at);
                            edited = at < part.hashes.len();
                        }
                        // A prior resize can mark the whole line, including its read prefix.
                        edited |= (part.joined < part.hashes.len() || !part.wrapped)
                            && (part.edited || edits.iter().any(|range| range.contains(&previous)));
                        // A later edit cannot move the start past a prefix still being read.
                        if part.joined > 0 || edited && (joined == 0 || previous == mark) {
                            joined = saved.len() + part.joined;
                        } else {
                            continuation = saved.len() + part.continuation as usize;
                        }
                    }
                    if part.reply_end != 0 {
                        if reply.is_empty() {
                            reply.start = saved.len() + part.joined;
                            continued = part.continues_reply;
                            // A refresh can read the rows above an unfinished reply.
                            if continued && !prior_edit {
                                joined = reply.start;
                            }
                        }
                        reply.end = saved.len() + part.reply_end as usize;
                        margin_stop = part.margin_stop;
                    }
                    // Blanks before the first edit on a row are original spaces.
                    let edit = part.boundary.unwrap_or(usize::MAX);
                    let blanks = (edit.min(part.edit_start as usize)..part.hashes.len())
                        .filter(|&i| part.hashes[i] == self.blank);
                    edits_at.extend(blanks.map(|i| saved.len() + i));
                    saved.extend(part.hashes);
                    connected = part.wrapped;
                }
                previous += 1;
                if starts.binary_search(&previous).is_ok() {
                    break;
                }
                if previous == mark && !edited && !old.front().is_some_and(|row| row.edited) {
                    // A return to column zero can undo a join, but not an edit.
                    joined = saved.len();
                }
            }
            if joined > 0 || edited {
                continuation = 0;
            }
            // The stored ends may start partway through the joined prefix.
            let skip = if above {
                0
            } else {
                mem::take(&mut skipped_cells).min(joined)
            };
            joined -= skip;
            reply.start = reply.start.saturating_sub(skip);
            reply.end = reply.end.saturating_sub(skip);
            column = column.and_then(|at| at.checked_sub(skip));
            let mut start = skip;
            let mut hashes = saved.drain(..).skip(skip);
            let mut original = original.into_iter().skip(skip);
            loop {
                let Some(end) = ends.next() else {
                    return;
                };
                let width = columns - usize::from(end.leading_spacer);
                let edit = edits_at.partition_point(|&at| at < start);
                let mut part = PreviousRow {
                    wrapped: end.wraps && hashes.len() >= width,
                    hashes: hashes.by_ref().take(width).collect(),
                    blanks: 0,
                    boundary: column.filter(|at| *at < width),
                    joined: joined.min(width),
                    continuation: continuation.min(width) as u32,
                    edit_start: edits_at
                        .get(edit)
                        .map_or(u32::MAX, |at| (at - start) as u32),
                    reply_end: if reply.start >= width {
                        0
                    } else {
                        reply.end.min(width) as u32
                    },
                    margin_stop,
                    margin_wrap: false,
                    margin_start,
                    continues_reply: continued && reply.start < width && reply.end != 0,
                    edited,
                    crossed,
                    margin_only,
                };
                if above {
                    self.above.push_back(part);
                } else if original.len() > 0 && end.wraps && joined >= width {
                    self.reader += 1;
                    for (dest, hash) in part.hashes.iter_mut().zip(&mut original) {
                        *dest = hash;
                    }
                    while part.hashes.last() == Some(&self.blank) {
                        part.hashes.pop();
                    }
                    self.above.push_back(PreviousRow {
                        hashes: part.hashes,
                        ..PreviousRow::default()
                    });
                } else {
                    self.rows.push_back(part);
                }
                if !end.wraps {
                    break;
                }
                start += width;
                column = column.and_then(|at| at.checked_sub(width));
                joined = joined.saturating_sub(width);
                continuation = continuation.saturating_sub(width);
                continued |= !margin_stop && reply.start < width && reply.end > width;
                reply.start = reply.start.saturating_sub(width);
                reply.end = reply.end.saturating_sub(width);
            }
        }
    }
}

impl<T> Grid<T> {
    // One source per observed row, independent of how many times a program
    // inserts, deletes or clears lines between accessibility updates.
    fn output_rows_mut(&mut self, range: Range<u64>, delta: i32) -> &mut [OutputRow] {
        let Some(output) = &mut self.output else {
            return &mut [];
        };
        if matches!(output.pending, Some(OutputChange::Reflow { .. })) {
            output.apply();
        }
        let mut moved_above = 0..0;
        if delta != 0 {
            // The rows vacated at one edge are blank. At the other edge
            // discard edits that left the scrolling region.
            let shift = |row: u64| {
                row.saturating_add_signed(i64::from(delta))
                    .clamp(range.start, range.end)
            };
            for dirty in output.changes.iter_mut().chain(&mut output.redraws) {
                if dirty.is_empty() {
                    continue;
                }
                if range.contains(&dirty.start) {
                    dirty.start = shift(dirty.start);
                }
                if range.start < dirty.end && dirty.end <= range.end {
                    dirty.end = shift(dirty.end);
                }
            }
            output.changes.retain(|dirty| !dirty.is_empty());
            output.redraws.retain(|dirty| !dirty.is_empty());
            let blank = if delta > 0 {
                range.start..shift(range.start)
            } else {
                // A later downward scroll must not treat these unread rows as status lines.
                let reader = output.reader;
                let count = u64::from(delta.unsigned_abs());
                moved_above = reader.max(range.start + count)..range.end.min(reader + count);
                if !moved_above.is_empty() {
                    output.touch(shift(moved_above.start)..shift(moved_above.end));
                }
                shift(range.end)..range.end
            };
            output.touch(blank);
        }
        let saved = output.saved_rows();
        let start = range.start.max(saved.start);
        let end = range.end.min(saved.end);
        if start >= end {
            return &mut [];
        }
        if delta == 0 {
            output.touch(start..end);
        }
        let change = output
            .pending
            .get_or_insert_with(|| OutputChange::Rows(start, VecDeque::new()));
        if let OutputChange::Blanks(row, first, rest, keep_wrap) = change {
            let mut line = OutputRow::unchanged(*row);
            line.keep_wrap = *keep_wrap;
            for cols in std::iter::once(first.clone()).chain(rest.drain(..)) {
                line.shift(cols, 0);
            }
            *change = OutputChange::Rows(*row, VecDeque::from([line]));
        } else if let OutputChange::Erase(row, keep) = change {
            let mut line = OutputRow::unchanged(*row);
            line.keep = *keep;
            *change = OutputChange::Rows(*row, VecDeque::from([line]));
        }
        let OutputChange::Rows(first, rows) = change else {
            unreachable!()
        };
        while start < *first {
            *first -= 1;
            rows.push_front(OutputRow::unchanged(*first));
        }
        rows.extend((*first + rows.len() as u64..end).map(OutputRow::unchanged));
        // An erase or insertion can leave unread text without a saved prefix.
        for row in moved_above.start.max(start)..moved_above.end.min(end) {
            rows[(row - *first) as usize].crossed = true;
        }
        &mut rows.make_contiguous()[(start - *first) as usize..(end - *first) as usize]
    }

    pub(super) fn forget_command(&mut self, rows: Range<u64>) {
        self.output_rows_mut(rows.clone(), 0)
            .fill(OutputRow::default());
        if let Some(output) = &mut self.output
            && rows.start < output.bottom
            && output.bottom <= rows.end
        {
            output.bottom_capped = true;
            output.bottom = if rows.start > output.saved_above().end {
                rows.start
            } else {
                0
            };
        }
    }

    // A cursor return can finish an earlier edit. Scrolling a status
    // line under the cursor only moves already visible text.
    fn scroll_past_reader(&mut self, rows: Range<u64>, count: u64) {
        let top = self.document_row(Line(0));
        let Some(output) = &mut self.output else {
            return;
        };
        if output.replacements.is_empty() && rows.start >= output.saved_above().end {
            return;
        }
        output.apply();
        if rows.start >= output.reader {
            return;
        }
        // Several short scrolls can carry the same row past the reader.
        let start = rows.start;
        let end = output.reader.min(rows.end.saturating_sub(count));
        let changed = |at| output.changes.iter().any(|range| range.contains(&at));
        let first = output.reader.saturating_sub(output.above.len() as u64);
        for at in start.max(first).max(top)..end {
            let old = &mut output.above[(at - first) as usize];
            if !old.crossed && !changed(at) {
                *old = output.capture.unwrap()(&self.raw[Line((at - top) as i32)]);
            }
        }
        output
            .distant
            .retain(|(at, old)| old.crossed || !(start..end).contains(at) || changed(*at));
    }

    pub(super) fn record_scroll(&mut self, lines: &Range<Line>, delta: i32)
    where
        T: GridCell + Default + PartialEq,
    {
        let rows = self.document_row(lines.start)..self.document_row(lines.end);
        if rows.is_empty() || delta == 0 {
            return;
        }
        if self.tracks_output() {
            self.finish_repaint();
            // A scroll can also move the wrap just above an unfinished reply.
            let output = self.output.as_mut().unwrap();
            if let Some(write) = output.rewrite
                && (rows.start..=rows.end).contains(&write.row)
            {
                output.save_continuation(write.row);
            }
            if rows.start <= self.marked_line.end && self.marked_line.start < rows.end {
                self.redraw_command();
            }
        }
        if rows.start < self.after_break && self.after_break <= rows.end {
            self.after_break = self
                .after_break
                .saturating_add_signed(i64::from(delta))
                .clamp(rows.start, rows.end);
        }
        if delta > 0 {
            self.scroll_past_reader(rows.clone(), delta as u64);
        }
        let mut incoming = 0..0;
        if let Some(output) = &mut self.output {
            let bottom = output.bottom;
            let shift_end = |end: u64| {
                end.saturating_add_signed(i64::from(delta))
                    .clamp(rows.start, rows.end)
            };
            let shifted = if rows.start < bottom && bottom < rows.end {
                shift_end(bottom)
            } else {
                bottom
            };
            let end = rows.end.min(bottom.max(shifted));
            if !output.replacements.is_empty() {
                output.apply();
            }
            let saved = output.saved_rows();
            if rows.start < saved.start && saved.start < rows.end
                || rows.start < saved.end && saved.end < end
            {
                output.apply();
                let saved = output.saved_rows();
                let count = u64::from(delta.unsigned_abs());
                // At each edge, only the rows crossing it can change how much
                // of an old line the reader can still compare.
                let upper = saved.start.max(rows.start + count)
                    ..saved.end.min(rows.end).min(saved.start + count);
                let lower = saved
                    .start
                    .max(rows.start)
                    .max(saved.end.saturating_sub(count))
                    ..saved.end.min(end.saturating_sub(count));
                let outgoing;
                (incoming, outgoing) = if delta > 0 {
                    (upper, lower)
                } else {
                    (lower, upper)
                };
                for row in outgoing {
                    let line = lines.start + (row - rows.start) as usize;
                    output.keep_edit(row, &self.raw[line], saved.end);
                }
            }
            output.bottom = shifted;
            let dropped = &mut output.evicted.dropped_before;
            if rows.start < *dropped && *dropped <= rows.end {
                *dropped = shift_end(*dropped);
            }
            let top = rows.start - lines.start.0 as u64;
            let shift = |at: u64| {
                if !rows.contains(&at) {
                    return Some(at);
                }
                let next = at.checked_add_signed(i64::from(delta))?;
                rows.contains(&next).then_some(next)
            };
            output.remap_evicted(top..top + self.lines as u64, |edit| {
                let Some(next) = shift(edit.start) else {
                    return false;
                };
                *edit = next..next + 1;
                true
            });
            output.rewrite = output.rewrite.and_then(|write| {
                let row = shift(write.row)?;
                Some(Rewrite { row, ..write })
            });
            output.distant.retain_mut(|(at, old)| {
                let Some(next) = shift(*at) else { return false };
                old.crossed |= *at >= output.reader && next < output.reader;
                *at = next;
                true
            });
        }
        let origins = self.output_rows_mut(rows.clone(), delta);
        let n = origins.len();
        let count = n.min(delta.unsigned_abs() as usize);
        let blank = if delta > 0 { 0..count } else { n - count..n };
        if delta > 0 {
            origins.rotate_right(count);
        } else {
            origins.rotate_left(count);
        }
        origins[blank].fill(OutputRow::default());
        // Keep edits below the scroll that leave the window as the reader follows its row up.
        if delta < 0
            && let Some(output) = &mut self.output
            && let Some(OutputChange::Rows(first, origins)) = &output.pending
            && OutputRow::reader_row(*first, origins, output.reader) < output.reader
        {
            let last = output.saved_rows().end;
            output.apply();
            let edge = output.saved_rows().end;
            let skip = edge.saturating_sub(rows.end) as usize;
            let below = (lines.end.0..self.lines as i32).map(Line);
            for (row, line) in (rows.end..last).zip(below).skip(skip) {
                output.keep_edit(row, &self.raw[line], edge);
            }
            output.rows.truncate(OUTPUT_READ_ROWS);
        }
        // Unedited rows moving into the window already have space there.
        // Filling the distant edit list with them could evict an unread result.
        if !incoming.is_empty() {
            let output = self.output.as_mut().unwrap();
            output.apply();
            let saved = output.saved_rows();
            for at in incoming.start.max(saved.start)..incoming.end.min(saved.end) {
                let source = lines.start + (at - rows.start) as usize - delta;
                let old = if let Some(i) = output.distant_index(at) {
                    output.distant.remove(i).unwrap().1
                } else if delta > 0 || output.untouched(at) {
                    output.capture.unwrap()(&self.raw[source])
                } else {
                    PreviousRow::default()
                };
                output.set_previous(at, old);
            }
        }
    }
}

impl Grid<Cell> {
    pub(crate) fn unsaved_margin_row(&self, line: Line) -> Option<PreviousRow> {
        let output = self.output.as_ref()?;
        let row = self.document_row(line);
        (output.distant_row(row) && output.distant_index(row).is_none())
            .then(|| output.capture.unwrap()(&self.raw[line]))
    }

    // A margin scroll can transfer just part of a distant row across the saved window.
    // Rows move in order so the source still contains its original cells.
    pub(crate) fn moved_columns(
        &mut self,
        line: Line,
        source: Option<Line>,
        cols: Range<usize>,
        before: Option<PreviousRow>,
        split: bool,
    ) {
        let dest = self.document_row(line);
        let from = source.map(|line| self.document_row(line));
        let output = self.output.as_mut().unwrap();
        let moves = |old: &PreviousRow| {
            let at = if old.margin_start {
                old.joined
            } else {
                (old.reply_end as usize).wrapping_sub(1)
            };
            old.has_margin() && cols.contains(&at)
        };
        let arrives = from.is_some_and(|row| output.previous(row).is_some_and(moves));
        // Text being written moves too, as when it wraps at the bottom margin.
        if let Some(write) = &mut output.rewrite {
            let inside = cols.contains(&(write.next as usize).wrapping_sub(1));
            if inside && from == Some(write.row) {
                write.row = dest;
            } else if write.row == dest && (inside || arrives) {
                output.rewrite = None;
            }
        }
        let output = self.output.as_ref().unwrap();
        let save_split = split && before.is_some();
        let previous = before
            .or_else(|| output.previous(dest).cloned())
            .unwrap_or_default();
        let mut old = VecDeque::from([previous]);
        let mut changed = source.is_none();
        let mut crossed = false;
        let mut reply = moves(&old[0]);
        if let Some(line) = source {
            let at = self.document_row(line);
            changed = output.changes.iter().any(|dirty| dirty.contains(&at));
            let previous = output.previous(at);
            let unread = at >= output.reader || previous.is_some_and(|old| old.crossed);
            let visible = !unread && !changed;
            crossed = unread && dest < output.reader;
            let capture = || output.capture.unwrap()(&self.raw[line]);
            old.push_back(match previous {
                Some(old) if !visible => old.clone(),
                None if !visible && !output.distant_row(at) => PreviousRow::default(),
                _ => capture(),
            });
            reply |= moves(&old[1]);
            // Moving unchanged cells must not pull an edit boundary into the margins.
            let clean = !crossed && !old[1].boundary.is_some_and(|at| cols.contains(&at));
            let mut current = None;
            if cols.clone().all(|col| {
                let hash = |row: &PreviousRow| row.hashes.get(col).copied().unwrap_or(output.blank);
                let incoming = hash(&old[1]);
                if reply || hash(&old[0]) != incoming {
                    return false;
                }
                if incoming == output.blank && self.raw[line][Column(col)].is_output_blank() {
                    return true;
                }
                clean && (visible || hash(current.get_or_insert_with(capture)) == incoming)
            }) {
                // Equal cells inside the margin can still lose the other half of a glyph.
                if save_split {
                    let output = self.output.as_mut().unwrap();
                    output.save_distant(dest, old.pop_front().unwrap(), output.saved_rows().end);
                }
                return;
            }
        }
        let mut origin = OutputRow::unchanged(0);
        let range = origin.edit(cols.clone());
        for (col, slot) in cols.clone().zip(origin.columns.range_mut(range)) {
            *slot = (1, col);
        }
        let mut moved = PreviousRow::remap(&origin, 0, &mut old, output.blank);
        if crossed {
            let current = output.capture.unwrap()(&self.raw[line]);
            moved.crossed |= current
                .hashes
                .iter()
                .enumerate()
                .take(cols.end)
                .skip(cols.start)
                .any(|(i, hash)| *hash != output.blank && moved.hashes.get(i) != Some(hash));
        }
        // A reply between the margins moves with its columns. One beside them stays.
        if reply {
            let from = old.drain(1..).find(moves).unwrap_or_default();
            moved.edited |= from.edited;
            moved.crossed |= crossed && from.reply_end != 0;
            moved.reply_end = from.reply_end.min(cols.end as u32);
            moved.margin_start = false;
            moved.margin_wrap = from.margin_wrap;
            moved.continues_reply = from.continues_reply;
            if from.continues_reply {
                moved.continue_at(from.joined.max(cols.start));
            } else if from.margin_wrap {
                moved.boundary = from.boundary.map(|at| at.max(cols.start));
            }
        } else if moved.has_margin() && cols.end < moved.reply_end as usize {
            moved.boundary = moved.boundary.map(|at| at.max(cols.end));
        }
        let output = self.output.as_mut().unwrap();
        if changed || crossed {
            output.touch(dest..dest + 1);
        }
        if let Some(i) = output.distant_index(dest) {
            output.distant.remove(i);
        }
        let saved = output.saved_rows();
        if saved.contains(&dest) {
            if !output.bottom_capped && source.is_some() && moved.len() != 0 {
                output.bottom = output.bottom.max(dest + 1);
            }
            output.set_previous(dest, moved);
        } else {
            let matches = !reply
                && !moved.has_margin()
                && moved.hashes == output.capture.unwrap()(&self.raw[line]).hashes;
            if !matches
                || !output.untouched(dest) && moved.len() != 0
                || moved.boundary.is_some_and(|at| at < moved.len())
            {
                moved.margin_only = matches && output.distant_row(dest);
                output.save_distant(dest, moved, saved.end);
            }
        }
    }

    pub(crate) fn record_edit(&mut self, line: Line, cols: Range<Column>, shift: i32) {
        if !self.tracks_output() || cols.is_empty() {
            return;
        }
        // Rectangle operations restore the wrap before reporting the changed cells.
        self.record_row_edit(
            self.document_row(line),
            cols.start.0..cols.end.0,
            shift,
            self.row_end(line).wraps,
        );
    }
}

impl<T> Grid<T> {
    pub(super) fn record_row_edit(
        &mut self,
        row: u64,
        cols: Range<usize>,
        shift: i32,
        keep_wrap: bool,
    ) {
        let Some(output) = &mut self.output else {
            return;
        };
        if let Some(i) = output.distant_index(row) {
            let old = &mut output.distant[i].1;
            old.margin_only = false;
            if shift == 0 {
                if keep_wrap {
                    old.edit_margin(cols.start, cols.end);
                }
                old.wrapped &= keep_wrap || cols.end < old.len();
                old.margin_stop &= old.wrapped;
                old.clear(&cols, output.blank);
                old.edited_from(cols.start, output.blank);
                return;
            }
            let mut line = OutputRow::unchanged(row);
            line.keep_wrap = keep_wrap;
            line.shift(cols, shift);
            *old = PreviousRow::remap(
                &line,
                row,
                &mut VecDeque::from([mem::take(old)]),
                output.blank,
            );
            return;
        }
        let update_wrap = keep_wrap || cols.end == self.columns;
        if shift == 0 && output.saved_rows().contains(&row) {
            if matches!(output.pending, Some(OutputChange::Erase(at, _)) if at == row) {
                output.apply();
            }
            match &mut output.pending {
                None => {
                    output.touch(row..row + 1);
                    output.pending = Some(OutputChange::Blanks(row, cols, Vec::new(), keep_wrap));
                    return;
                }
                Some(OutputChange::Blanks(at, first, rest, wrapped))
                    if *at == row && rest.len() < self.columns =>
                {
                    // The whole edit span shares the last change to the right margin.
                    if update_wrap {
                        *wrapped = keep_wrap;
                    }
                    let last = rest.last_mut().unwrap_or(first);
                    if last.end == cols.start {
                        last.end = cols.end;
                    } else if cols.end == last.start {
                        last.start = cols.start;
                    } else {
                        rest.push(cols);
                    }
                    return;
                }
                _ => {}
            }
        }
        if let [line] = self.output_rows_mut(row..row + 1, 0) {
            if update_wrap {
                line.keep_wrap = keep_wrap;
            }
            line.shift(cols, shift);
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
        if self.tracks_output() {
            self.finish_repaint();
            let output = self.output.as_mut().unwrap();
            if keep == 0 {
                output.redraws.retain_mut(|range| {
                    if rows.contains(&range.start) {
                        range.start = rows.end;
                    }
                    !range.is_empty()
                });
            }
            for (row, old) in &mut output.distant {
                if rows.contains(row) {
                    old.erase_suffix(keep);
                }
            }
            if rows.end == rows.start + 1 && output.saved_rows().contains(&rows.start) {
                if matches!(output.pending, Some(OutputChange::Blanks(at, ..)) if at == rows.start)
                {
                    output.apply();
                }
                match &mut output.pending {
                    None => {
                        output.touch(rows.clone());
                        output.pending = Some(OutputChange::Erase(rows.start, keep));
                        return;
                    }
                    Some(OutputChange::Erase(row, end)) if *row == rows.start => {
                        *end = (*end).min(keep);
                        return;
                    }
                    _ => {}
                }
            }
        }
        for row in self.output_rows_mut(rows, 0) {
            row.keep = row.keep.min(keep);
            row.columns.truncate(keep.saturating_sub(row.edited));
            if row.columns.is_empty() {
                row.edited = usize::MAX;
            }
        }
    }
}

impl Grid<Cell> {
    pub(crate) fn record_margin_scroll(&mut self, lines: Range<Line>, columns: Range<Column>) {
        if !self.tracks_output() || lines.is_empty() {
            return;
        }
        self.finish_repaint();
        let rows = self.document_row(lines.start)..self.document_row(lines.end);
        let command = &self.marked_line;
        let mut overlap = rows.start.max(command.start)..rows.end.min(command.end + 1);
        if overlap.any(|row| {
            let line = lines.start + (row - rows.start) as usize;
            self.raw[line][columns.clone()]
                .iter()
                .any(|cell| !cell.is_output_blank())
        }) {
            self.redraw_command();
        }
        let output = self.output.as_mut().unwrap();
        output.apply();
        output.save_margin_reply();
        if let Some(rows) = self.mark_completed(rows) {
            if self.after_break <= rows.end {
                self.after_break = rows.start;
            } else {
                self.output.as_mut().unwrap().redraw(rows);
            }
        }
    }
}

pub(super) struct OutputLine {
    cells: usize,
    occupied: Vec<bool>,
}

impl<T: GridCell + Default + PartialEq> Grid<T> {
    // Repainting a wide glyph or a combining sequence advances the grid
    // revision several times even when the text stays the same.
    pub(super) fn preserve_reflow(&mut self, wide_repaint: bool) {
        let before = self.revision();
        let point = self.cursor.point;
        // A wide repaint can remove or restore the preceding spacer. Check
        // that wrap at this width before coalescing another resize.
        let check_spacer = wide_repaint
            && point.column == 0
            && point.line != self.topmost_line()
            && self.row_end(point.line - 1).leading_spacer;
        if let Some(output) = &mut self.output
            && let Some(OutputChange::Reflow {
                revision,
                reprinted,
                ..
            }) = &mut output.pending
            && (*revision == before || check_spacer)
        {
            *reprinted = !check_spacer;
        }
    }

    // A resize and its history budget invalidate cached selections, but
    // consecutive resizes can still share a reflow until the next write.
    pub(super) fn mark_resize(&mut self) -> u64 {
        let before = self.revision();
        self.mark_changed();
        let after = self.revision();
        if let Some(output) = &mut self.output
            && let Some(OutputChange::Reflow {
                revision,
                origin,
                reprinted,
                ..
            }) = &mut output.pending
            && (*revision == before || *reprinted && output.repaint.is_none())
            && *origin == self.history_origin
        {
            *revision = after;
            *reprinted = false;
        }
        after
    }

    #[cold]
    pub(super) fn discard_tail(&mut self, lines: Range<Line>) {
        let bottom = self.document_row(lines.start);
        let mut observed = self.output.take();
        // A cut beyond the saved window must not split the reader's prefix
        // at a temporary width.
        if let Some(output) = &mut observed
            && bottom > output.saved_above().end
            && let Some(OutputChange::Reflow {
                revision,
                origin,
                from,
                row,
                starts,
                ends,
                skipped_cells,
                below,
                ..
            }) = &mut output.pending
            && *revision == self.revision()
            && *origin == self.history_origin
        {
            let retained = (bottom - *from) as usize;
            let padding = (lines.start.0..lines.end.0).all(|i| self.raw[Line(i)].occupied() == 0);
            if padding || retained >= ends.len() {
                ends.truncate(retained);
                below.retain(|(row, _)| *row < bottom);
                if !padding {
                    // Match the last surviving logical line to its original rows.
                    let first = starts.partition_point(|&start| start <= output.reader);
                    let top = self.document_row(Line(0));
                    let line = |at: u64| Line((at as i64 - top as i64) as i32);
                    let mut breaks = self
                        .hard_breaks(line(*row)..lines.start - 1i32)
                        .take(starts.len() + 1 - first)
                        .peekable();
                    let (scan_start, base_cells) = match breaks.peek() {
                        Some(&cut) => (line(cut), 0),
                        None => (line((*from).max(*row)), *skipped_cells),
                    };
                    let past = first + breaks.count();
                    if let Some(&cut) = starts.get(past) {
                        output.rows.truncate((cut - output.reader) as usize);
                    }
                    if self.row_end(lines.start - 1i32).wraps
                        && let Some(&start) = past.checked_sub(1).and_then(|i| starts.get(i))
                    {
                        self.trim_wrapped_output(
                            output,
                            start,
                            scan_start..lines.start,
                            base_cells,
                        );
                    }
                }
                output.distant.retain(|(row, _)| *row < bottom);
                output.redraws.retain_mut(|range| {
                    range.end = range.end.min(bottom);
                    !range.is_empty()
                });
                self.after_break = self.after_break.min(bottom);
                self.output = observed;
                return;
            }
        }
        self.output = observed;
        if self.tracks_output() || bottom < self.after_break {
            self.record_erase(lines, 0);
        }
    }

    fn trim_wrapped_output(
        &self,
        output: &mut ObservedOutput<T>,
        start: u64,
        lines: Range<Line>,
        base_cells: usize,
    ) {
        let mut replacements = output.replacements.iter().peekable();
        let mut above = 0;
        for (row, old) in (start..output.reader).rev().zip(output.above.iter().rev()) {
            let current = replacements.next_if(|(at, _)| *at == row);
            above += current.map_or(old, |(_, new)| new).hashes.len();
        }
        let offset = start.saturating_sub(output.reader) as usize;
        let needed = above
            + output
                .rows
                .iter()
                .skip(offset)
                .map(|old| old.hashes.len())
                .sum::<usize>();
        // A wide glyph can leave at most one spacer at a wrapped margin.
        let rows = (lines.end.0 - lines.start.0) as usize;
        let minimum = rows.saturating_mul(self.columns.saturating_sub(1).max(1));
        if base_cells.saturating_add(minimum) >= needed {
            return;
        }
        let mut cells = base_cells + self.wrapped_cells(lines);
        let first = output.reader.saturating_sub(output.above.len() as u64);
        let mut replacements = output.replacements.iter_mut().rev().peekable();
        let rows = output.above.iter_mut().chain(&mut output.rows);
        for (row, old) in (first..)
            .zip(rows)
            .skip(start.saturating_sub(first) as usize)
        {
            old.truncate(cells);
            cells -= if let Some((_, current)) = replacements.next_if(|(at, _)| *at == row) {
                current.truncate(cells);
                current.hashes.len()
            } else {
                old.hashes.len()
            };
        }
    }

    fn wrapped_cells(&self, lines: Range<Line>) -> usize {
        let hot = self.ring_top_line();
        let mut cells = 0;
        if lines.start < hot
            && let Some(store) = self.raw.cold()
        {
            cells = store
                .wrapped_cells(self.raw.cold_id(lines.start)..self.raw.cold_id(lines.end.min(hot)));
        }
        for (_, end) in self.row_ends(lines.start.max(hot)..lines.end) {
            cells += self.columns - usize::from(end.leading_spacer);
        }
        cells
    }

    // A partial scroll or reflow can mix finished and unfinished text on one row.
    pub(super) fn mark_completed(&mut self, mut rows: Range<u64>) -> Option<Range<u64>> {
        let output = self.output.as_ref().unwrap();
        let unfinished = || output.redraws.iter().chain(&output.archived);
        if rows.start >= self.after_break
            || self.after_break >= rows.end
                && !unfinished().any(|r| r.start < rows.end && rows.start < r.end)
        {
            return None;
        }
        // Only a boundary inside the reader window needs cold rows in the ring.
        let hot = self.document_row(self.ring_top_line());
        let limit = hot.saturating_sub(OUTPUT_READ_ROWS as u64);
        let first = if rows.start < limit && !unfinished().any(|r| (limit..=hot).contains(&r.start))
        {
            hot
        } else {
            rows.start.max(limit)
        };
        let complete = |row: &u64| !unfinished().any(|r| r.contains(row));
        let mut completed = (first..rows.end.min(self.after_break))
            .filter(complete)
            .peekable();
        let top = self.document_row(Line(0));
        let line_of = |row: u64| Line((row as i64 - top as i64) as i32);
        if let Some(&row) = completed.peek()
            && row < hot
        {
            self.raw.promote_to(line_of(row));
        }
        for row in completed {
            let cells = &mut self.raw[line_of(row)][..];
            for cell in cells
                .iter_mut()
                .rev()
                .skip_while(|cell| cell.is_output_padding())
            {
                cell.flags_mut().insert(Flags::COMPLETED_OUTPUT);
            }
        }
        // Keep a completed cold prefix outside the redraw without decoding it.
        let hot = self.document_row(self.ring_top_line());
        if rows.start < hot && hot < rows.end && hot <= self.after_break && complete(&(hot - 1)) {
            rows.start = hot;
        }
        Some(rows)
    }

    fn redraw_command(&mut self) {
        let command = &self.marked_line;
        if command.open {
            self.mark_echo(command.start, command.end);
        }
        self.marked_line.redrawn = true;
    }

    // A changed continuation needs its whole logical line when a resize joins rows.
    pub(super) fn complete_distant(&mut self) {
        let output = self.output.as_ref().unwrap();
        // Consecutive resizes without intervening writes share the same saved lines.
        if output.pending.is_some() {
            return;
        }
        // The first reflow may widen the grid before a later narrowing.
        let reader = output.reader;
        let scan = output.bottom > reader;
        if !scan
            && output.distant.is_empty()
            && (output.changes.is_empty()
                || output.replacements.is_empty()
                    && output.changes.iter().all(|r| r.start >= reader))
        {
            return;
        }
        let top = self.document_row(Line(0));
        let bottom = top + self.screen_lines() as u64;
        let mut output = self.output.take().unwrap();
        let edge = output.saved_rows().end;
        // A focused read clears the changes but leaves edits below the cursor
        // unread. Recheck them before reflow can push them out of the window.
        let mut changed = output.changed().unwrap_or(output.reader..output.reader);
        if scan {
            changed.start = changed.start.min(output.reader);
            changed.end = edge;
        }
        let first = self.history_origin.max(output.saved_above().start);
        let end = edge.min(output.bottom).max(output.reader).min(bottom);
        // Reflow restores a wrapped prefix from the saved rows. Duplicating
        // it here can cost the last row of the same line.
        let continued = edge < bottom
            && output.untouched(edge)
            && output.rows.len() == OUTPUT_READ_ROWS
            && output.rows.iter().all(|old| old.wrapped);
        for row in changed.start.max(first)..changed.end.min(end) {
            if row < output.reader && output.distant_full() || row >= output.reader && continued {
                continue;
            }
            let line = Line((row as i64 - top as i64) as i32);
            self.with_row(line, |cells| output.keep_edit(row, cells, output.reader));
        }
        // Save edits before filling the remaining slots with unchanged continuations.
        if self.history_origin < edge {
            for row in edge..bottom {
                let line = Line((row as i64 - top as i64) as i32);
                if output.distant_full() || !output.untouched(row) || !self.row_end(line - 1).wraps
                {
                    break;
                }
                if output.distant_index(row).is_none() {
                    output.save_distant(row, self.with_row(line, output.capture.unwrap()), edge);
                }
            }
        }
        let mut i = 0;
        while i < output.distant.len() && !output.distant_full() {
            let (at, ref old) = output.distant[i];
            i += 1;
            if old.margin_only || !(self.history_origin..bottom).contains(&at) {
                continue;
            }
            let line = Line((at as i64 - top as i64) as i32);
            let mut add = |row: u64, line: Line| {
                if output.distant_full() || output.distant_index(row).is_some() {
                    return;
                }
                let old = if output.distant_row(row) {
                    self.with_row(line, output.capture.unwrap())
                } else {
                    output.previous(row).cloned().unwrap_or_default()
                };
                output.save_distant(row, old, edge);
                // Evicting an earlier margin boundary shifts the current row left.
                if output.distant[i - 1].0 != at {
                    i -= 1;
                }
            };
            if at > self.history_origin && self.row_end(line - 1).wraps {
                add(at - 1, line - 1);
            }
            if at + 1 < bottom && self.row_end(line).wraps {
                add(at + 1, line + 1);
            }
        }
        self.output = Some(output);
    }

    fn output_end(&self, line: Line) -> usize {
        let width = self.row_occupied(line).0;
        if line == self.cursor.point.line {
            width.max(self.cursor.point.column.0 + usize::from(self.cursor.input_needs_wrap))
        } else {
            width
        }
    }

    pub(super) fn output_distance(&self, mark: u64, columns: usize) -> Option<OutputLine> {
        // A wrap can span both the reader's rows and the distant rows.
        let limit = 2 * OUTPUT_READ_ROWS;
        if self.cursor_row().abs_diff(mark) > limit as u64 || mark < self.history_origin {
            return None;
        }
        let from = Line((mark as i64 - self.document_row(Line(0)) as i64) as i32);
        let mut distance = 0;
        for (at, end) in self
            .row_ends(from..self.cursor.point.line + OUTPUT_READ_ROWS)
            .take(limit)
        {
            let width = if end.wraps {
                self.columns - usize::from(end.leading_spacer)
            } else {
                self.output_end(at)
            };
            distance += width;
            if columns == 1 {
                distance -= self.with_row(at, |row| {
                    row.stored()
                        .iter()
                        .take(width)
                        .filter(|cell| cell.flags().contains(Flags::WIDE_CHAR_SPACER))
                        .count()
                });
            }
            if !end.wraps {
                // Compare spaces and pending overwrites before reflow. Wide glyphs
                // can leave a column unused even when the pane grows.
                let mut occupied = Vec::new();
                let min_width = columns.saturating_sub(1).max(1);
                if self.max_scroll_limit.saturating_add(self.lines) > OUTPUT_READ_ROWS
                    && distance / min_width >= OUTPUT_READ_ROWS - 1
                {
                    let output = self.output.as_ref().unwrap();
                    occupied.reserve_exact(distance);
                    let _ = self.visit_rows(from..=at, |_, cells| {
                        let mut current = output.capture.unwrap()(cells);
                        if columns == 1 {
                            current.collapse_wide(output.blank);
                        }
                        occupied.extend(current.hashes.iter().map(|&hash| hash != output.blank));
                        ControlFlow::<()>::Continue(())
                    });
                }
                return Some(OutputLine {
                    cells: distance,
                    occupied,
                });
            }
        }
        None
    }

    pub(super) fn reflow_output(
        &mut self,
        revision: u64,
        (cursor, mark): (u64, u64),
        (reader, column, distance, reply, start): (u64, usize, Option<OutputLine>, u64, u64),
        (mut before, old, completed): (Vec<u64>, usize, Option<u64>),
        clamped: usize,
        evicted: &[RowEnd],
    ) {
        // Reflow can push the original cursor row into history. Align the
        // logical lines there, even if the terminal cursor had to stay on screen.
        let mapped = self.cursor_row().saturating_sub(clamped as u64);
        let (after, new) = if mapped < self.history_origin - evicted.len() as u64 {
            self.marked_line.open = false;
            (Vec::new(), 0)
        } else {
            self.output_rows(clamped, evicted, Some((old, reader)))
        };
        let remap = |i: usize| after.get((i + new).checked_sub(old)?).copied();
        let boundary = |row| {
            let at = remap(before.binary_search(&row).ok()?)?;
            // A clipped line starts before the first retained row. Only its tail can align it.
            Some(if row == mark { at.min(reader) } else { at })
        };
        // A shortened command can leave untouched rows in the middle of
        // a soft wrap. Keep them inside the same logical line.
        let containing = |row| before.partition_point(|&start| start <= row).checked_sub(1);
        let command_boundary = |row| {
            let i = containing(row)?;
            let offset = row - before[i];
            let start = remap(i)?;
            Some((start + offset).min(remap(i + 1).unwrap_or(u64::MAX)))
        };
        let command = &mut self.marked_line;
        if command.open {
            let span = command.end.saturating_sub(command.start);
            // When the cursor is above the command, a blank row left at the
            // cursor can shift the logical boundaries relative to the echo.
            command.end = if command.end == cursor {
                mapped
            } else {
                reply.saturating_sub(1)
            };
            // Keeping the cursor visible can discard the entire echo at the bottom.
            command.open = start <= command.end;
            command.start = start.min(command.end);
            command.redrawn |= command.end - command.start < span;
            // Narrowing can push command rows past the reach of mark_echo.
            let leaving = command.start..command.end.saturating_sub(OUTPUT_READ_ROWS as u64);
            self.mark_cells(leaving);
        } else {
            if start <= mapped {
                command.start = start;
            }
            if let Some(next) = command_boundary(command.end + 1) {
                command.end = next.saturating_sub(1);
            } else if reply <= mapped {
                command.end = reply.saturating_sub(1);
            }
        }
        // Narrowing can consume blank rows below the cursor. Their boundaries
        // fall at the new bottom, unlike lines lost above the saved window.
        let remap_bottom = |i: usize| {
            let index = (i + new).checked_sub(old)?;
            after.get(index).or_else(|| after.last()).copied()
        };
        let remap_end = |row| remap_bottom(before.partition_point(|&start| start < row));
        self.after_break = if before
            .first()
            .is_some_and(|&first| self.after_break < first)
        {
            self.history_origin
        } else if after.is_empty() {
            mapped.max(self.history_origin)
        } else {
            remap_end(self.after_break).unwrap_or(self.history_origin)
        };
        let output = self.output.as_ref().unwrap();
        let next = before.partition_point(|&start| start <= mark);
        let edge = remap(next).and_then(|row| row.checked_sub(1));
        // Only the first resize has the original continuation rows.
        let first_complete =
            self.history_origin + u64::from(evicted.last().is_some_and(|end| end.wraps));
        let limit = OUTPUT_READ_ROWS as u64;
        let line = next.checked_sub(1);
        let anchor = line
            .and_then(|i| Some((i, remap(i)?)))
            .filter(|&(i, _)| mark - before[i] <= output.above.len() as u64);
        let align_tail = mark < cursor
            && distance.is_some()
            && output.replacements.is_empty()
            && anchor.is_none_or(|(i, start)| {
                start < first_complete
                    || output.pending.is_none()
                        && before.get(next).is_some_and(|&end| end - before[i] > limit)
                    || edge.is_some_and(|last| last.saturating_sub(start) >= 2 * limit)
            });
        if !output.distant.is_empty() {
            self.reflow_distant(
                boundary,
                |at| containing(at).and_then(remap),
                first_complete,
                |at| align_tail && containing(at) == line,
            );
        }
        let top = self.document_row(Line(0));
        let output = self.output.as_mut().unwrap();
        if let Some(write) = output.rewrite {
            let column =
                self.cursor.point.column.0 as u32 + u32::from(self.cursor.input_needs_wrap);
            output.rewrite = (clamped == 0 && mapped >= self.history_origin && !after.is_empty())
                .then_some(Rewrite {
                    row: mapped,
                    next: column,
                    end: column + write.end.saturating_sub(write.next),
                    start: write.start + column as i32 - write.next as i32,
                    left: 0,
                });
        }
        // Whole rows of a cold prefix have no per-cell completion flags.
        let prefix = completed.and_then(|end| {
            let &start = after.iter().rfind(|&&row| row <= end)?;
            Some(start..end)
        });
        let remap_range = |range: &mut Range<u64>| {
            // Clip at the first line shared by both windows.
            let index = containing(range.start).unwrap_or(0);
            let start = after.get((index + new).saturating_sub(old)).copied();
            let end = remap_end(range.end);
            let (Some(start), Some(end)) = (start, end) else {
                return false;
            };
            *range = start..end;
            if let Some(prefix) = &prefix
                && prefix.contains(&start)
            {
                range.start = prefix.end;
            }
            !range.is_empty()
        };
        output.archived.retain_mut(remap_range);
        output.redraws.retain_mut(remap_range);
        output.reflowed = true;
        // Only the original coordinates identify which fragment of a join was edited.
        let mut edits = output.changes.clone();
        // A scroll before the next read still needs to distinguish writes from moved text.
        for dirty in &mut output.changes {
            dirty.start = containing(dirty.start).and_then(remap).unwrap_or(0);
            let past = before.partition_point(|&start| start < dirty.end);
            dirty.end = remap(past).unwrap_or(u64::MAX);
        }
        let replacement = !output.replacements.is_empty();
        let anchor = anchor.filter(|&(i, start)| {
            mark == before[i]
                || mapped.saturating_sub(start) < limit
                || replacement
                || i + 1 < old && !output.distant.is_empty()
        });
        let floor = if mark > cursor {
            mapped.max(self.history_origin)
        } else {
            self.history_origin
        };
        let mut has_more = mark + limit < output.bottom;
        if output.bottom > 0 {
            // An old bottom scrolled out of the map could hide a new reply.
            output.bottom = containing(output.bottom)
                .and_then(remap_bottom)
                .unwrap_or(0);
        }
        let dropped = &mut output.evicted.dropped_before;
        if *dropped > 0 {
            *dropped = remap_end(*dropped)
                .unwrap_or_else(|| after.first().copied().unwrap_or(0))
                .min(output.bottom);
        }
        output.remap_evicted(top..top + self.lines as u64, remap_range);
        let current = match &output.pending {
            Some(OutputChange::Reflow {
                revision: last,
                row: previous,
                starts,
                ..
            }) if *last == revision && *previous == mark => {
                Some(starts.partition_point(|&start| start <= output.reader))
            }
            _ => None,
        };
        // An evicted start can leave the end of this line outside the saved window.
        let mut tail = distance.as_ref().zip(edge.filter(|&r| r >= floor));
        if let Some((i, row)) = anchor.filter(|&(_, row)| {
            let aligned = if replacement {
                // A full eviction buffer can start in the middle of a wrap.
                (row != self.history_origin || row >= first_complete)
                    && (evicted.len() < OUTPUT_READ_ROWS
                        || row > self.history_origin - evicted.len() as u64)
            } else {
                reader >= floor && !align_tail
            };
            aligned || tail.is_none()
        }) {
            // A replacement can span thousands of wraps. Locate its end
            // before reading any row ends for the saved window.
            let shape = &output.replacement_shape;
            let width = self.columns as u32;
            let was_clipped = output.saved_above().end > mark;
            let (advance, dropped) = if !replacement {
                (0, 0)
            } else if width == 1 {
                let glyphs = u64::from(output.replacement_glyphs);
                (glyphs, shape.d - glyphs)
            } else {
                (shape.row_of(0, shape.d, width).0, 0)
            };
            let reader = (row + advance).min(edge.unwrap_or(top + self.lines as u64));
            let window_end = (reader + limit).min(top + self.lines as u64);
            let earliest = if replacement { window_end } else { row }.saturating_sub(limit);
            let mut from = row.max(earliest);
            let clipped = from > row;
            let skipped_cells = shape.boundary(0, from - row, width) as usize;
            // A later scroll may carry a row above the reader past it.
            // Include complete logical lines that fit the window in both layouts.
            let mut first = i;
            while first > 0
                && !was_clipped
                && current.is_none_or(|count| i + 1 - first < count)
                && let Some(start) = remap(first - 1)
                && start >= earliest
                && mark - before[first - 1] <= limit
            {
                first -= 1;
                from = start;
            }
            before.truncate(i + 1 + OUTPUT_READ_ROWS);
            before.drain(..first);
            let line = Line((from as i64 - top as i64) as i32);
            let lost = self.history_origin.saturating_sub(from) as usize;
            let ends = evicted[evicted.len() - lost..]
                .iter()
                .copied()
                .chain(self.row_ends(line..).map(|(_, end)| end))
                .take((window_end - from) as usize)
                .collect();
            let revision_after = self.revision();
            let output = self.output.as_mut().unwrap();
            let keep = if clipped { 1 } else { i + 1 - first };
            if let Some(current) = current
                && current >= keep
                && let Some(OutputChange::Reflow {
                    starts,
                    has_more: earlier_more,
                    edits: earlier,
                    ..
                }) = &mut output.pending
            {
                before = mem::take(starts);
                before.drain(..current - keep);
                edits = mem::take(earlier);
                has_more |= *earlier_more;
            } else {
                output.apply();
            }
            if self.columns == 1 {
                output.collapse_wide();
            }
            // Coalesced resizes still use the original reader and line starts.
            let entering = has_more
                .then(|| before.partition_point(|&start| start <= output.reader + limit))
                .and_then(|past| past.checked_sub(1))
                .and_then(|index| remap(first + index));
            // Widening can bring lower rows into the window. Capturing them
            // must not commit a replacement at an intermediate width.
            let mut below = Vec::new();
            if let Some(start) = entering
                && start > row
            {
                let end = window_end.min(output.bottom);
                let output = self.output.as_ref().unwrap();
                for at in start.max(from).max(self.history_origin)..end {
                    if output.untouched(at) {
                        let line = Line((at as i64 - top as i64) as i32);
                        below.push((at, self.with_row(line, output.capture.unwrap())));
                    }
                }
            }
            let output = self.output.as_mut().unwrap();
            output.pending = Some(OutputChange::Reflow {
                revision: revision_after,
                reprinted: false,
                from,
                row,
                origin: self.history_origin,
                starts: before,
                columns: self.columns,
                ends,
                skipped_cells,
                has_more,
                below,
                edits,
            });
            if lost > 0 || dropped > 0 {
                // Widening cannot restore evicted rows or dropped wide spacers.
                output.apply();
            }
        } else {
            // The cursor can be evicted along with the line's start. If the
            // line still reaches history, its first hard break anchors the tail.
            if after.is_empty()
                && let Some(saved_line) = &distance
                && reader < floor
                && (column + saved_line.cells).div_ceil(self.columns) as u64 > floor - reader
            {
                tail = self
                    .row_ends(self.topmost_line()..)
                    .take(OUTPUT_READ_ROWS)
                    .find(|(_, end)| !end.wraps)
                    .map(|(line, _)| (saved_line, self.document_row(line)));
            }
            if tail.is_some() || (mark < cursor && reader >= floor && reader <= mapped) {
                let output = self.output.as_mut().unwrap();
                let mut end = cursor;
                let mut past = next;
                if let Some(current) = current
                    && let Some(OutputChange::Reflow {
                        starts,
                        edits: original,
                        ..
                    }) = output.pending.take()
                {
                    // The intermediate layout starts at the first wrap, which
                    // can precede the original reader in scrollback.
                    let mut replacements = output.replacements.drain(..).peekable();
                    while output.reader > starts[current - 1]
                        && let Some(above) = output.above.pop_back()
                    {
                        output.reader -= 1;
                        let row = replacements
                            .next_if(|(row, _)| *row == output.reader)
                            .map_or(above, |(_, current)| current);
                        output.rows.push_front(row);
                    }
                    end = if next < old { u64::MAX } else { output.reader };
                    before = starts;
                    past = current;
                    edits = original;
                }
                before.drain(..past);
                self.reflow_tail(before, end, floor, tail, (reader, column), &edits);
                return;
            }
            let output = self.output.as_mut().unwrap();
            output.pending = None;
            output.replacements.clear();
            output.above.clear();
            output.rows.clear();
            // A burst can put the reader outside the saved rows in either layout.
            output.reader = if mark > cursor {
                reader.max(mapped)
            } else if mark == cursor {
                mapped
            } else {
                reader.min(mapped)
            }
            .max(self.history_origin);
        }
    }

    // A resize can split a distant edit, or move a saved line outside the reader's window.
    fn reflow_distant(
        &mut self,
        boundary: impl Fn(u64) -> Option<u64>,
        line_start: impl Fn(u64) -> Option<u64>,
        first_complete: u64,
        in_tail: impl Fn(u64) -> bool,
    ) {
        let mut output = self.output.take().unwrap();
        let mark = output.saved_above().end;
        // The reader may be inside a soft wrap. Only its retained prefix can
        // overlap a distant line, and a replacement can still move the reader.
        let above = if output.replacements.is_empty() {
            output.above.len()
        } else {
            0
        };
        let reader = (mark.saturating_sub(above as u64)..=mark)
            .rev()
            .find_map(&boundary);
        let mut saved: std::collections::BTreeMap<_, _> = output.distant.drain(..).collect();
        // Restore each clipped start from the reader's window. A prefix alone
        // cannot recover an evicted tail and would mask the longer saved line.
        let clipped: Vec<_> = saved
            .range(mark + 1..=output.saved_rows().end)
            .map(|(&at, _)| at)
            .filter(|&at| {
                !saved.contains_key(&(at - 1))
                    && boundary(at).is_none()
                    && !output.evicted.contains(at)
            })
            .collect();
        if !clipped.is_empty() {
            // Applying an intermediate width can truncate a joined prefix.
            // Project only the saved rows needed to restore the clipped starts.
            let mut projected = output.pending.as_ref().map(|pending| ObservedOutput::<T> {
                reader: output.reader,
                above: output.above.clone(),
                rows: output.rows.clone(),
                replacements: output.replacements.clone(),
                pending: Some(pending.clone()),
                blank: output.blank,
                ..Default::default()
            });
            let window = projected.as_mut().unwrap_or(&mut output);
            window.apply();
            for first in clipped {
                // Trailing blank rows have no saved hashes, but still separate logical lines.
                debug_assert!(first <= window.saved_rows().end);
                if let Some(start) = (window.saved_above().start..first)
                    .rev()
                    .find(|&row| boundary(row).is_some())
                {
                    for row in start..first {
                        saved
                            .entry(row)
                            .or_insert_with(|| window.previous(row).cloned().unwrap_or_default());
                    }
                }
            }
        }
        if in_tail(mark) && output.pending.is_none() && output.rows.len() == OUTPUT_READ_ROWS {
            // A wrap can cross the lower edge of the comparison window.
            let mut next = output.saved_rows().end;
            while in_tail(next)
                && let Some(old) = saved.remove(&next)
            {
                output.rows.push_back(old);
                next += 1;
            }
        }
        if self.columns == 1 {
            for old in saved.values_mut() {
                old.collapse_wide(output.blank);
            }
        }
        let mut group = ObservedOutput::<T> {
            blank: output.blank,
            ..Default::default()
        };
        let top = self.document_row(Line(0));
        let mut remaining = OUTPUT_READ_ROWS;
        while let Some((at, old)) = saved.pop_first() {
            if in_tail(at) {
                continue;
            }
            let Some(row) = boundary(at) else {
                if !old.margin_only && line_start(at).is_none_or(|start| start >= first_complete) {
                    output.evicted.insert(at);
                }
                continue;
            };
            group.reader = at;
            group.rows.push_back(old);
            while saved.first_key_value().is_some_and(|(&next, _)| {
                next == at + group.rows.len() as u64 && boundary(next).is_none()
            }) {
                group.rows.push_back(saved.pop_first().unwrap().1);
            }
            if row < first_complete {
                group.rows.clear();
                continue;
            }
            let line = Line((row as i64 - top as i64) as i32);
            // Drop duplicate rows before evicting the tail of a long line.
            let overlap = reader.filter(|&start| start <= row).map_or(0, |start| {
                (start + OUTPUT_READ_ROWS as u64).saturating_sub(row) as usize
            });
            let ends = self
                .row_ends(line..)
                .take(remaining + overlap + 1)
                .map(|(_, end)| end);
            // A gap before another edit on this line is not an untouched tail.
            let partial = group.rows.back().is_some_and(|old| old.wrapped)
                && boundary(at + group.rows.len() as u64).is_none()
                && saved
                    .first_key_value()
                    .is_none_or(|(&next, _)| line_start(next) != Some(row));
            group.reflow((mark, row), &[at], self.columns, ends, &output.changes, 0);
            if partial {
                // A saved prefix makes an uncovered suffix look unread. Only
                // edits and rows inside the reader's window need the suffix.
                let covered = group.rows.iter().take_while(|old| old.wrapped).count();
                group.rows.truncate((covered + 1).max(overlap));
                for i in covered..group.rows.len() {
                    let current = self.with_row(line + i, output.capture.unwrap());
                    let old = &mut group.rows[i];
                    if i >= overlap && current.matches_prefix(&old.hashes) {
                        group.rows.pop_back();
                        break;
                    }
                    old.hashes
                        .extend(current.hashes.into_iter().skip(old.hashes.len()));
                    old.wrapped = current.wrapped;
                }
            }
            // A partial margin prefix would make the rest look unread on widening.
            if group.rows.front().is_some_and(|old| old.margin_only)
                && output.distant.len() + group.rows.len() > OUTPUT_READ_ROWS
            {
                group.rows.clear();
                continue;
            }
            // A duplicate in the reader's window must not displace a later edit.
            let space = remaining.saturating_sub(saved.len());
            let skip = overlap.min(group.rows.len().saturating_sub(space));
            if group.rows.len() > remaining + skip {
                output.evicted.insert(at);
            }
            for (at, old) in (row..).zip(group.rows.drain(..)).skip(skip).take(remaining) {
                remaining -= usize::from(!old.margin_only);
                output.save_distant(at, old, mark + OUTPUT_READ_ROWS as u64);
            }
        }
        self.output = Some(output);
    }

    fn reflow_tail(
        &mut self,
        mut starts: Vec<u64>,
        cursor: u64,
        floor: u64,
        tail: Option<(&OutputLine, u64)>,
        (reader, column): (u64, usize),
        edits: &[Range<u64>],
    ) {
        let mut output = self.output.take().unwrap();
        output.apply();
        output.replacements.clear();
        if self.columns == 1 {
            output.collapse_wide();
        }
        let top = self.document_row(Line(0));
        let line_of = |row: u64| Line((row as i64 - top as i64) as i32);
        let end = cursor.min(
            starts
                .first()
                .copied()
                .unwrap_or(u64::MAX)
                .saturating_sub(1),
        );
        let mut edge = reader.max(floor);
        let mut width = column;
        let mut source = 0;
        if let Some((original, mut last)) = tail {
            let mut distance = original.cells;
            let mut skip = 0;
            for old in &output.rows {
                let at = output.reader + skip;
                if reader < floor
                    || last >= reader + OUTPUT_READ_ROWS as u64
                    || at >= end
                    || !old.wrapped
                    || old.edited
                    || edits.iter().any(|edit| edit.contains(&at))
                {
                    break;
                }
                distance = distance.saturating_sub(old.hashes.len());
                skip += 1;
            }
            let line = line_of(last);
            let mut offset = self.output_end(line);
            for (_, end) in self.row_ends(line - OUTPUT_READ_ROWS..line).rev() {
                if offset >= distance || !end.wraps || last == floor {
                    break;
                }
                offset += self.columns - usize::from(end.leading_spacer);
                last -= 1;
            }
            if reader < floor && offset < distance && last > floor {
                // The surviving wrap can extend beyond the saved rows.
                offset += self.wrapped_cells(line_of(floor)..line_of(last));
                last = floor;
            }
            if last == floor && offset < distance {
                // The surviving tail starts inside a saved row.
                edge = floor;
                width = 0;
                output.rows.drain(..skip as usize);
                output.reader += skip;
                source = original.cells - offset;
                let mut lost = distance - offset;
                for old in &mut output.rows {
                    let count = lost.min(old.hashes.len());
                    old.hashes.drain(..count);
                    old.boundary = old.boundary.and_then(|at| at.checked_sub(count));
                    old.joined = old.joined.saturating_sub(count);
                    old.continuation = old.continuation.saturating_sub(count as u32);
                    old.edit_start = old.edit_start.saturating_sub(count as u32);
                    old.reply_end = old.reply_end.saturating_sub(count as u32);
                    lost -= count;
                    if lost == 0 || !old.wrapped {
                        break;
                    }
                }
            } else if skip != 0 && offset >= distance {
                // Trailing blanks count toward a join even if unoccupied.
                edge = last;
                width = offset - distance;
                source = original.cells - distance;
                output.above.extend(output.rows.drain(..skip as usize));
                output.reader += skip;
            }
        }
        let line = line_of(edge);
        let mut older = mem::take(&mut output.above)
            .into_iter()
            .rev()
            .take_while(|row| row.wrapped)
            .flat_map(|old| old.hashes.into_iter().rev());
        let mut saved = output.rows.pop_front().unwrap_or_default();
        let mut prefix: Vec<_> = older.by_ref().take(width).collect();
        // A very wide pane can join history from beyond the saved rows.
        prefix.resize(width, PreviousRow::UNTRACKED);
        prefix.reverse();
        saved.boundary = saved.boundary.map(|at| at + width);
        if saved.reply_end != 0 {
            saved.reply_end += width as u32;
        }
        saved.joined += width;
        saved.edit_start = saved.edit_start.saturating_add(width as u32);
        prefix.append(&mut saved.hashes);
        saved.hashes = prefix;
        output.rows.push_front(saved);
        let limit = edge + OUTPUT_READ_ROWS as u64;
        if let Some((original, last)) = tail
            && last >= limit
        {
            // Follow only this logical line. An erase can disconnect a saved wrap.
            let rows = mem::take(&mut output.rows);
            let wraps = rows.iter().take_while(|part| part.wrapped).count();
            let count = starts.first().map_or(rows.len(), |&next| {
                next.saturating_sub(output.reader) as usize
            });
            let mut row = limit;
            let at = self.wrapped_cells(line..line_of(row));
            let mut saved = rows
                .iter()
                .take(count.min(wraps + 1))
                .flat_map(|part| part.hashes.iter().copied())
                .skip(at);
            let mut current = original
                .occupied
                .get(source + at.saturating_sub(width)..)
                .unwrap_or_default();
            let mut continued = None;
            while row <= last && !current.is_empty() {
                let clean = saved
                    .clone()
                    .chain(std::iter::repeat(output.blank))
                    .zip(current)
                    .take_while(|&(hash, &occupied)| hash != output.blank || !occupied)
                    .count();
                if clean == current.len() {
                    break;
                }
                if clean >= self.columns {
                    let next = row + (clean / self.columns) as u64;
                    if next > last {
                        break;
                    }
                    let cells = self.wrapped_cells(line_of(row)..line_of(next));
                    saved.by_ref().take(cells).count();
                    current = &current[cells..];
                    row = next;
                    continue;
                }
                if output.distant_full() {
                    // Keep the untouched gap before an unread suffix.
                    if output.bottom <= last + 1 {
                        output.bottom = output.bottom.min(row);
                    } else {
                        // Rows above the bitmap share one cutoff.
                        let cutoff = output.evicted.view.start.saturating_sub(1).min(last);
                        for missing in row.max(cutoff)..=last {
                            output.evicted.insert(missing);
                        }
                    }
                    break;
                }
                let end = self.row_end(line_of(row));
                let cells = self.columns - usize::from(end.leading_spacer);
                let hashes: Vec<_> = saved.by_ref().take(cells).collect();
                let (part, rest) = current.split_at(cells.min(current.len()));
                current = rest;
                if clean < part.len() {
                    let continues_reply = clean == 0 && continued == Some(row);
                    continued = if hashes.is_empty() {
                        continues_reply
                    } else {
                        hashes.last() == Some(&output.blank) && part.last() == Some(&true)
                            || hashes.len() < part.len()
                    }
                    .then_some(row + 1);
                    let old = PreviousRow {
                        hashes,
                        wrapped: end.wraps,
                        joined: clean,
                        continues_reply,
                        ..PreviousRow::default()
                    };
                    output.save_distant(row, old, limit);
                }
                row += 1;
            }
            output.rows = rows;
        }
        starts.insert(0, output.reader);
        let ends = self
            .row_ends(line..)
            .take(OUTPUT_READ_ROWS)
            .map(|(_, end)| end);
        output.reflow((output.reader, edge), &starts, self.columns, ends, edits, 0);
        // The tail includes the joined prefix at the reader. A distant
        // fragment can end at the old hard break in the same row.
        output.distant.retain(|(at, _)| *at != edge);
        for (_, end) in self
            .row_ends(line - OUTPUT_READ_ROWS..line)
            .rev()
            .take_while(|(_, end)| end.wraps)
        {
            let width = self.columns - usize::from(end.leading_spacer);
            let mut hashes: Vec<_> = older.by_ref().take(width).collect();
            if hashes.len() != width {
                break;
            }
            hashes.reverse();
            output.above.push_front(PreviousRow {
                hashes,
                wrapped: true,
                ..PreviousRow::default()
            });
        }
        self.output = Some(output);
    }

    fn hard_breaks(&self, lines: Range<Line>) -> impl Iterator<Item = u64> + '_ {
        let hot = self.ring_top_line();
        let cold = self.raw.cold().into_iter().flat_map(move |store| {
            let start = self.raw.cold_id(lines.start.max(self.topmost_line()));
            let end = self.raw.cold_id(lines.end.min(hot));
            store
                .hard_breaks(start..end)
                .map(move |id| self.history_origin + (id - store.base()))
        });
        self.row_ends(lines.start.max(hot)..lines.end)
            .rev()
            .filter(|(at, end)| !end.wraps || *at == self.bottommost_line())
            .map(|(at, _)| self.document_row(at) + 1)
            .chain(cold)
    }

    // Hard breaks stay in order relative to the cursor, including those
    // below it when a program moves back up to edit an earlier row.
    pub(super) fn output_rows(
        &self,
        clamped: usize,
        evicted: &[RowEnd],
        old: Option<(usize, u64)>,
    ) -> (Vec<u64>, usize) {
        let output = self.output.as_ref().unwrap();
        let cursor = self.cursor_row().saturating_sub(clamped as u64);
        let line = self.cursor.point.line - clamped;
        let limit = OUTPUT_READ_ROWS as i32 + 1;
        let mut starts = Vec::new();
        // Include the break just before the first saved row. A jump back
        // to the cursor can leave an edit anywhere in the visible grid.
        let first = cursor.saturating_sub(limit as u64);
        let command = &self.marked_line;
        let depth = if !output.distant.is_empty()
            || command.redrawn && command.start < first && first <= command.end
        {
            limit.saturating_add(line.0.max(0))
        } else {
            limit
        };
        let origin = self.history_origin - evicted.len() as u64;
        let top = cursor.saturating_sub(depth as u64);
        starts.extend(self.hard_breaks(line - depth..self.bottommost_line() + 1));
        for (i, end) in evicted.iter().enumerate().rev() {
            let next = origin + i as u64 + 1;
            if !end.wraps && cursor.saturating_sub(next) < depth as u64 {
                starts.push(next);
            }
        }
        let below = starts.partition_point(|&start| start > cursor);
        if top <= origin {
            starts.push(origin);
        } else if top > self.history_origin {
            // Before reflow, cover the burst scan and its first line. After
            // reflow only the number of hard breaks still identifies those lines.
            let mut unfinished = output.archived.iter().chain(&output.redraws);
            let pending = match output.pending {
                Some(OutputChange::Reflow { row, .. }) => row < top,
                _ => !output.distant.is_empty() && output.reader < top,
            };
            let extra = match old {
                Some((old, reader)) if reader < top || unfinished.next().is_some() => {
                    old.saturating_sub(starts.len() - below)
                }
                None if pending
                    || unfinished.any(|r| r.start <= top && r.end > self.history_origin) =>
                {
                    2 * OUTPUT_READ_ROWS + 1
                }
                _ => 0,
            };
            starts.extend(
                self.hard_breaks(self.topmost_line()..line - depth)
                    .chain([self.history_origin])
                    .take(extra),
            );
        }
        starts.reverse();
        let above = starts.len() - below;
        (starts, above)
    }
}
