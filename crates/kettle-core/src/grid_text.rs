//! Spacer-aware reconstruction of a grid row's text.
//!
//! A wide (CJK / emoji) glyph occupies two cells: the glyph lives in column `N`
//! (`Flags::WIDE_CHAR`) and a literal space is written into column `N+1`
//! (`Flags::WIDE_CHAR_SPACER`). Naively pushing `cell.c` for every column injects
//! that space, so `世界` reconstructs as `世 界` — and search, link/path
//! detection, quick-select hints, and the agent screen-scrape never match across
//! wide text. This single helper skips the spacer cells while keeping the
//! byte→column map exact. Every consumer shares it, so they can't drift apart.

use std::ops::ControlFlow;

pub use alacritty_terminal::grid::OutputSnapshot;
use alacritty_terminal::grid::{Dimensions, Grid, ObservedOutput, PreviousRow, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};

/// True for a cell that only pads out a wide glyph (the trailing space cell, or
/// the leading spacer used when a wide glyph would straddle the last column).
pub(crate) fn is_spacer(flags: Flags) -> bool {
    flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

/// A place in a pane's output: a document row (monotonic, see
/// `Grid::history_origin`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputCursor {
    row: u64,
}

impl OutputCursor {
    /// The document row.
    pub fn row(&self) -> u64 {
        self.row
    }
}

/// The output a reader has not had since `seen` (for screen readers).
#[derive(Debug, PartialEq, Eq)]
pub enum NewOutput {
    Lines(Vec<String>),
    /// More rows than are worth reading out; how many.
    Many(u64),
}

/// Rows past which new output is counted rather than read.
const OUTPUT_READ_ROWS: u64 = alacritty_terminal::grid::OUTPUT_READ_ROWS as u64;

/// The last grid revision and viewport observed by this reader.
#[derive(Clone, Debug, Default)]
pub struct OutputHistory {
    last: Option<(u64, u64, bool)>,
    width: usize,
}

// A deletion can leave any prefix intact. Compare visible text without
// retaining the contents of a background pane or a command being typed.
fn prefixes(cells: &Row<Cell>) -> impl ExactSizeIterator<Item = u64> + '_ {
    let length = cells.output_length().0;
    cells.into_iter().take(length).map(cell_hash)
}

fn spoken_cell(cell: &Cell) -> (char, &[char]) {
    if cell.flags.contains(Flags::COMMAND_ECHO) {
        (' ', &[])
    } else {
        crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default())
    }
}

fn comparable_cell(cell: &Cell) -> (char, &[char]) {
    match spoken_cell(cell) {
        ('\t', []) => (' ', &[]),
        text => text,
    }
}

fn cell_hash(cell: &Cell) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if is_spacer(cell.flags) {
        return PreviousRow::WIDE_SPACER;
    }
    let mut hash = DefaultHasher::new();
    comparable_cell(cell).hash(&mut hash);
    hash.finish().max(PreviousRow::WIDE_SPACER + 1)
}

fn wraps(cells: &Row<Cell>) -> bool {
    cells[Column(cells.len() - 1)]
        .flags
        .contains(Flags::WRAPLINE)
}

fn previous_row(cells: &Row<Cell>) -> PreviousRow {
    PreviousRow {
        hashes: prefixes(cells).collect(),
        wrapped: wraps(cells),
        ..PreviousRow::default()
    }
}

fn discarded(cell: &Cell, archived: bool) -> bool {
    archived && !cell.flags.contains(Flags::COMPLETED_OUTPUT)
}

fn unread_from(old: &PreviousRow, cells: &Row<Cell>, archived: bool) -> (usize, bool) {
    let len = cells.output_length().0;
    let n = old.hashes.len().min(len);
    // Spaces can clear part of a row in the same update that completes it.
    let blank = cell_hash(&Cell::default());
    let matching = cells
        .into_iter()
        .take(n)
        .zip(&old.hashes)
        .take_while(|(cell, old)| {
            // A discarded redraw must not restart speech at an already read suffix.
            if discarded(cell, archived) {
                return true;
            }
            let new = cell_hash(cell);
            new == **old || new == blank || **old == PreviousRow::UNTRACKED
        })
        .count();
    let unchanged = matching == len;
    // A reply can extend past blanked cells. A later cursor jump can also
    // append text beyond a shorter reply, leaving its prefix unchanged.
    let extends_prefix = !unchanged && (old.continues_reply || old.reply_end as usize > matching);
    let pending =
        old.reply_end != 0 && !old.margin_stop && (old.boundary.is_none() || extends_prefix);
    let from = if matching == n && !pending {
        n
    } else if old.has_margin() {
        // Text left of a margin is not part of the reply, so read it only if it changed.
        let at = old.boundary.unwrap_or(old.joined);
        if unchanged { at } else { at.min(matching) }
    } else if let Some(at) = old.boundary
        && matching >= at
    {
        at
    } else if matching >= old.joined {
        old.joined
    } else {
        0
    };
    (from, unchanged)
}

fn already_read(old: Option<&PreviousRow>, cells: &Row<Cell>, archived: bool, echo: usize) -> bool {
    let len = cells.output_length().0;
    let from = old.map_or(0, |old| unread_from(old, cells, archived).0);
    cells
        .into_iter()
        .take(len)
        .skip(from.max(echo))
        .all(|cell| {
            if is_spacer(cell.flags) || discarded(cell, archived) {
                return true;
            }
            let (ch, marks) = spoken_cell(cell);
            ch.is_whitespace() && marks.iter().all(|c| c.is_whitespace())
        })
}

impl OutputHistory {
    /// Read only completed rows. Bind pre-existing text to its row across cursor motion.
    pub fn read(
        &mut self,
        snapshot: OutputSnapshot<'_>,
        seen: Option<OutputCursor>,
        input: Option<u64>,
    ) -> (OutputCursor, NewOutput) {
        snapshot.read(
            seen.is_some(),
            cell_hash(&Cell::default()),
            previous_row,
            |grid, saved| self.read_rows(grid, saved, seen, input),
        )
    }

    fn read_rows(
        &mut self,
        grid: &Grid<Cell>,
        saved: &mut ObservedOutput,
        seen: Option<OutputCursor>,
        input: Option<u64>,
    ) -> (OutputCursor, NewOutput) {
        let row = grid.cursor_row();
        let line = grid.cursor.point.line;
        let key = (grid.revision(), row, seen.is_some());
        let now = OutputCursor { row };
        if self.last == Some(key) && saved.changed().is_none() {
            return (now, NewOutput::Lines(Vec::new()));
        }
        let limit = grid
            .screen_lines()
            .saturating_sub(line.0 as usize)
            .min(OUTPUT_READ_ROWS as usize);
        let (back, output) = if seen.is_some() {
            let output = read_output(grid, input, saved);
            let left = row.saturating_sub(saved.reader) as usize;
            saved.rows.drain(..left.min(saved.rows.len()));
            // A redraw can replace a completed row before the cursor returns
            // to it. Compare against the earlier text, including any erases.
            let back = saved.reader.saturating_sub(row) as usize;
            let kept = back.min(saved.above.len());
            for old in saved.above.drain(saved.above.len() - kept..).rev() {
                saved.rows.push_front(old);
            }
            (limit.min(back - kept), output)
        } else {
            (limit, NewOutput::Lines(Vec::new()))
        };
        // A reply moved into a redrawn command can start above the old reader.
        let first = input
            .map_or(saved.reader, |end| grid.first_output_row(end))
            .min(saved.reader);
        let previous = if seen.is_some() {
            let spoken = saved.reader.min(row).saturating_sub(first) as usize;
            saved
                .above
                .truncate(saved.above.len().saturating_sub(spoken));
            Some(first)
        } else {
            self.last
                .filter(|(_, last, active)| !active && *last <= row)
                .map(|(_, last, _)| last)
                .filter(|last| {
                    saved.changed().is_none_or(|dirty| dirty.start >= *last)
                        && self.width == grid.columns()
                })
        };
        if previous != Some(row) {
            // A taller viewport can pull history into a scroll before the next read.
            let depth = (row - grid.history_origin()).min(OUTPUT_READ_ROWS) as usize;
            let advance =
                previous.map_or(depth, |last| depth.min(row.saturating_sub(last) as usize));
            saved
                .above
                .drain(..saved.above.len().saturating_sub(depth - advance));
            let missing = depth - advance - saved.above.len();
            if missing > 0 {
                let _ = grid.visit_rows_rev(line - depth..line - depth + missing, |_, cells| {
                    saved.above.push_front(previous_row(cells));
                    ControlFlow::<()>::Continue(())
                });
            }
            let _ = grid.visit_rows(line - advance..line, |_, cells| {
                saved.above.push_back(previous_row(cells));
                ControlFlow::<()>::Continue(())
            });
        }
        let resized = self.width != grid.columns();
        self.last = Some(key);
        self.width = grid.columns();
        // On first observation or beyond the saved rows, only the visible
        // text can tell us what was already on screen.
        saved.rows.truncate(limit - back);
        let start = line + back as i32;
        // Reflow can put a reply on the current row above the saved reader.
        // It remains unread until the cursor leaves it.
        let reply = input
            .filter(|_| seen.is_some())
            .map(|end| grid.first_output_row(end)..=end);
        let _ = grid.visit_rows_rev(line..start, |at, cells| {
            let here = row + (at - line).0 as u64;
            let old = if reply.as_ref().is_some_and(|range| range.contains(&here)) {
                PreviousRow::default()
            } else {
                previous_row(cells)
            };
            saved.rows.push_front(old);
            ControlFlow::<()>::Continue(())
        });
        // A background refresh can catch a repaint before its accent or width selector.
        let mut repaint = 0..0;
        if let Some((start, first, next)) = saved.repaint_cells() {
            let wide = |cell: &Cell| cell.flags.contains(Flags::WIDE_CHAR);
            let live = grid.with_row(line, |cells| wide(&cells[Column(start)]));
            let width = next.map_or(1 + usize::from(wide(first) || live), |cell| {
                2 + usize::from(wide(cell))
            });
            repaint = start..start + width;
            if seen.is_none() {
                let blank = cell_hash(&Cell::default());
                let spacer = PreviousRow::WIDE_SPACER;
                let second = next.map_or(if wide(first) { spacer } else { blank }, cell_hash);
                saved.observe_repaint(&[cell_hash(first), second, spacer][..width], grid.columns());
            }
        }
        // A downward jump can bring untouched rows from beyond the original window.
        let below = row.max(saved.reader + OUTPUT_READ_ROWS);
        let end = saved.bottom.min(row + limit as u64);
        if seen.is_some() && below < end {
            let i = (below - row) as usize;
            saved.rows.resize_with(i, PreviousRow::default);
            let _ = grid.visit_rows(line + i..line + (end - row) as usize, |at, cells| {
                let old = if saved.untouched(row + (at - line).0 as u64) {
                    previous_row(cells)
                } else {
                    PreviousRow::default()
                };
                saved.rows.push_back(old);
                ControlFlow::<()>::Continue(())
            });
        }
        // On a focused refresh, keep pending edits outside the new window.
        let bottom = row + (grid.screen_lines() - line.0 as usize) as u64;
        saved.distant.retain_mut(|(at, old)| {
            if seen.is_none() || *at < grid.history_origin() || *at >= bottom {
                return false;
            }
            if *at < row {
                if *at >= first {
                    return false;
                }
                let Some(i) = saved.above.len().checked_sub((row - *at) as usize) else {
                    return true;
                };
                saved.above[i] = std::mem::take(old);
                return false;
            }
            let i = (*at - row) as usize;
            if i >= limit {
                return true;
            }
            if saved.rows.len() <= i {
                saved.rows.resize_with(i + 1, PreviousRow::default);
            }
            saved.rows[i] = std::mem::take(old);
            false
        });
        // A redraw can replace the saved prefix, even with ordinary spaces.
        if let Some(dirty) = saved.changed() {
            let blank = cell_hash(&Cell::default());
            if dirty.start < row && seen.is_some() {
                // Empty or unchanged rows crossing the reader are still status text.
                let touched = (row - dirty.start.max(grid.history_origin())) as usize;
                for (i, previous) in saved.above.iter_mut().rev().take(touched).enumerate() {
                    if previous.crossed {
                        previous.crossed = grid.with_row(line - (i + 1), |cells| {
                            unread_from(previous, cells, false).0 < cells.output_length().0
                        });
                    }
                }
                // A new wrap over unchanged text still counts as already read.
                let depth = saved.above.len();
                let _ = grid.visit_rows_rev(line - depth..line, |at, cells| {
                    if !wraps(cells) {
                        return ControlFlow::Break(());
                    }
                    let previous = &mut saved.above[depth - (line - at).0 as usize];
                    if !previous.wrapped && previous.boundary.is_none() {
                        let mut current = prefixes(cells);
                        let width = current.len();
                        if current
                            .by_ref()
                            .take(previous.hashes.len())
                            .eq(previous.hashes.iter().copied())
                            && current.all(|hash| hash == blank)
                        {
                            previous.hashes.resize(width, blank);
                            previous.wrapped = true;
                        }
                    }
                    ControlFlow::Continue(())
                });
            }
            let from = dirty.start.saturating_sub(row) as usize;
            let end = saved.rows.len().min(dirty.end.saturating_sub(row) as usize);
            if from < end {
                let _ = grid.visit_rows(line + from..line + end, |at, cells| {
                    let previous = &mut saved.rows[(at - line).0 as usize];
                    // After reflow the cursor may land just past a joined prefix.
                    // A return to column zero still reads a rewrite from the start.
                    if resized && at == line && previous.boundary.is_none() {
                        previous.joined = previous.joined.min(grid.cursor.point.column.0);
                    }
                    let mut erased = None;
                    for (i, (cell, old)) in cells.into_iter().zip(&mut previous.hashes).enumerate()
                    {
                        if *old == PreviousRow::UNTRACKED {
                            *old = cell_hash(cell);
                        } else if (at != line || !repaint.contains(&i)) && *old != cell_hash(cell) {
                            *old = blank;
                            previous.edited = true;
                            previous.edit_start = previous.edit_start.min(i as u32);
                            if !is_spacer(cell.flags) && comparable_cell(cell) == (' ', &[]) {
                                erased.get_or_insert(i);
                            }
                        }
                    }
                    if let Some(from) = erased {
                        previous.edited_from(from, blank);
                    }
                    ControlFlow::<()>::Continue(())
                });
            }
        }
        while saved.rows.back().is_some_and(|old| old.hashes.is_empty()) {
            saved.rows.pop_back();
        }
        (now, output)
    }
}

/// Read the rest of the reader's row and each row the cursor has left since.
/// Skip the current row and any input through the row where a command was submitted.
fn read_output(grid: &Grid<Cell>, input: Option<u64>, saved: &mut ObservedOutput) -> NewOutput {
    let prior = &*saved;
    let origin = grid.history_origin();
    let history = grid.history_size() as u64;
    let now = grid.cursor_row();
    let mut first = input
        .map_or(prior.reader, |end| grid.first_output_row(end))
        .max(origin);
    if first >= now {
        return NewOutput::Lines(Vec::new());
    }
    let line_of = |row: u64| Line(((row - origin) as i64 - history as i64) as i32);
    // The first marked cell can stay cold across several resizes.
    let mut echo_end = 0;
    if input.is_some_and(|end| first <= end) && line_of(first) < grid.ring_top_line() {
        let last = grid
            .ring_top_line()
            .min(line_of(first) + OUTPUT_READ_ROWS as usize);
        let _ = grid.visit_rows(line_of(first)..=last, |line, cells| {
            if let Some(column) = cells
                .into_iter()
                .position(|cell| cell.flags.contains(Flags::COLD_ECHO))
            {
                first = (origin + history).saturating_add_signed(i64::from(line.0));
                echo_end = column;
            } else if wraps(cells) {
                return ControlFlow::Continue(());
            }
            ControlFlow::Break(())
        });
    }
    let echo_row = first;
    let echo = |row| if row == echo_row { echo_end } else { 0 };
    let untouched = |row| row >= prior.reader + OUTPUT_READ_ROWS && prior.untouched(row);
    let archived = |row| prior.archived.iter().any(|lines| lines.contains(&row));
    // A resize can leave the first reply inside the command and carry its
    // old suffix onto another row. Count just the rows with new output.
    let mut gap = 0..0;
    let mut edits = Vec::new();
    let mut stop = first;
    let mut count = now - first;
    if count > OUTPUT_READ_ROWS {
        let end = input.unwrap_or(first).max(first);
        // Shrinking a tall pane can move gaps between edits into history.
        let limit = prior.tracked_rows().max(2 * OUTPUT_READ_ROWS);
        stop = now.min(end.saturating_add(limit));
        // Narrowing can spread the old screen over thousands of rows.
        if stop < now {
            gap = prior.reflow_gap(end..now);
            for &(row, _) in &prior.distant {
                if gap.contains(&row) {
                    edits.push(row);
                }
            }
            edits.sort_unstable();
            count -= gap.end - gap.start - edits.len() as u64;
            if gap.start <= stop {
                stop = now.min(stop + (gap.end - gap.start));
            }
        }
    }
    let ranges = |from, to| {
        std::iter::once(from..gap.start)
            .chain(edits.iter().map(|&at| at..at + 1))
            .chain(std::iter::once(gap.end..to))
            .map(move |span| span.start.max(from)..span.end.min(to))
            .filter(|span| !span.is_empty())
            .map(|span| line_of(span.start)..line_of(span.end))
    };
    if count > OUTPUT_READ_ROWS && first < stop {
        let mut scan = ranges(first, stop);
        let mut compare = |line: Line, cells: &Row<Cell>| {
            let row = (origin + history).saturating_add_signed(i64::from(line.0));
            let old = prior.previous(row);
            if old.is_none() && untouched(row) || already_read(old, cells, archived(row), echo(row))
            {
                count -= 1;
                if first == row {
                    first += 1;
                }
                if count <= OUTPUT_READ_ROWS {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        };
        let _ = scan.try_for_each(|rows| grid.visit_rows(rows, &mut compare));
    }
    if count > OUTPUT_READ_ROWS {
        return NewOutput::Many(count);
    }
    let (mut text, mut lines) = (String::new(), Vec::new());
    let mut prefix_only = false;
    let mut finish = |text: &mut String, prefix_only: bool| {
        let piece = text.trim();
        if !prefix_only && !piece.is_empty() {
            lines.push(piece.to_string());
        }
        text.clear();
    };
    // A one-column pane would otherwise announce each letter separately.
    let join_wraps = grid.columns() == 1;
    let mut continuation = None;
    let mut collect = |line: Line, cells: &Row<Cell>| {
        let row = (origin + history).saturating_add_signed(i64::from(line.0));
        let archived = archived(row);
        let old = prior.previous(row);
        let follows_wrap = continuation == Some(row);
        let (from, unchanged) = old.map_or((0, false), |old| unread_from(old, cells, archived));
        // New text left of a margin is not part of the reply that wrapped there.
        let continues_reply = follows_wrap
            && old.is_some_and(|old| {
                old.continues_reply && (!old.margin_start || from >= old.joined)
            });
        let mut wraps = wraps(cells);
        if !(continues_reply || join_wraps && follows_wrap) {
            finish(&mut text, prefix_only);
            prefix_only = false;
        }
        let mut end = cells.len();
        let from = if let Some(old) = old {
            let reply = old.reply_end as usize;
            if reply > 0
                && (reply < old.hashes.len() || old.margin_wrap)
                && prefixes(cells)
                    .skip(reply)
                    .eq(old.hashes.iter().skip(reply).copied())
            {
                end = reply;
                wraps |= old.margin_wrap
                    && cells
                        .into_iter()
                        .nth(reply - 1)
                        .is_some_and(|cell| cell.flags.contains(Flags::REPLY_WRAP));
            }
            // After a wide glyph is blanked, the matching prefix belongs
            // to the reply only if a later wrap contains a replacement.
            if unchanged
                && text.is_empty()
                && old.wraps_reply()
                && let Some(at) = old.boundary
            {
                prefix_only = true;
                at
            } else {
                prefix_only &= unchanged;
                if continues_reply {
                    // An erase can set the boundary after letters in this reply.
                    old.joined
                } else {
                    from
                }
            }
        } else if untouched(row) {
            // A longer jump can leave a short unread tail beyond the saved
            // rows. Only edits in that part of the old viewport are new.
            return ControlFlow::Continue(());
        } else {
            prefix_only = false;
            0
        };
        let from = from.max(echo(row));
        for cell in cells.into_iter().take(end).skip(from) {
            if is_spacer(cell.flags) || discarded(cell, archived) {
                continue;
            }
            let (ch, marks) = spoken_cell(cell);
            text.push(ch);
            text.extend(marks);
        }
        continuation = ((!join_wraps || from == 0) && wraps).then_some(row + 1);
        ControlFlow::<()>::Continue(())
    };
    let _ = ranges(first, now).try_for_each(|rows| grid.visit_rows(rows, &mut collect));
    // The next refresh starts on the continuation, without the matching prefix.
    if prefix_only
        && continuation == Some(now)
        && let Some(next) = saved.previous_mut(now)
        && next.continues_reply
    {
        next.boundary = Some(next.joined);
    }
    finish(&mut text, prefix_only);
    NewOutput::Lines(lines)
}

/// Rebuild row `line`'s text into `text` (cleared first), pushing to
/// `col_of_byte` the originating grid column for each UTF-8 byte appended — so a
/// regex match offset maps back to the exact column. Wide-char spacer cells are
/// skipped. Callers reuse both buffers across rows to amortize allocation.
///
/// A cell carrying combining (zero-width) marks — a decomposed `e` + U+0301, an
/// emoji ZWJ sequence, a variation selector — contributes its base char *and*
/// every `zerowidth()` mark, so search / link-detect / scrape see the full
/// grapheme rather than a stripped `e`. Each appended mark maps to the SAME
/// originating grid column as its base cell in `col_of_byte`, so a match offset
/// that lands on a mark still translates back to the base column.
pub fn row_text_into(
    grid: &Grid<Cell>,
    line: i32,
    cols: usize,
    text: &mut String,
    col_of_byte: &mut Vec<usize>,
) {
    text.clear();
    col_of_byte.clear();
    append_row(grid, line, cols, text, &mut |c| col_of_byte.push(c));
}

/// Append row `line`'s text to `text`, calling `byte_from` with the
/// originating grid column once per UTF-8 byte appended.
fn append_row(
    grid: &Grid<Cell>,
    line: i32,
    cols: usize,
    text: &mut String,
    byte_from: &mut impl FnMut(usize),
) {
    grid.with_row(Line(line), |row| {
        append_row_cells(row, cols, text, byte_from)
    });
}

/// [`append_row`] for a row already lent by the grid.
pub(crate) fn append_row_cells(
    row: &Row<Cell>,
    cols: usize,
    text: &mut String,
    byte_from: &mut impl FnMut(usize),
) {
    debug_assert!(
        cols <= row.len(),
        "{cols} columns of a {}-column row",
        row.len()
    );
    for (c, cell) in row.into_iter().take(cols).enumerate() {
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

/// Most viewport rows one soft-wrapped logical line may join, so a pathological
/// screen of wrapped text costs a bounded scan per detection.
pub const MAX_LOGICAL_ROWS: usize = 16;

/// What [`logical_line_into`] read: the index of the first row it did not
/// consume, and whether the logical line goes on past what it read. A line
/// cut before its first row continues from a row above (out of view, or
/// before a bound); one cut after its last row continues below it. A match
/// touching a cut edge may be the fragment of a longer token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicalLine {
    pub next: usize,
    pub cut_before: bool,
    pub cut_after: bool,
}

/// Whether grid line `line` exists and ends in a soft wrap into the line below.
pub(crate) fn soft_wraps(grid: &Grid<Cell>, line: i32, cols: usize) -> bool {
    let top = -(grid.history_size() as i32);
    let bottom = grid.screen_lines() as i32 - 1;
    if cols == 0 || !(top..=bottom).contains(&line) {
        return false;
    }
    if cols == grid.columns() {
        grid.row_end(Line(line)).wraps
    } else {
        // A caller reading fewer columns than the grid has ends rows there.
        grid.with_row(Line(line), |row| {
            row[Column(cols - 1)].flags.contains(Flags::WRAPLINE)
        })
    }
}

/// Rebuild the soft-wrapped logical line that starts at `lines[first]` into
/// `text` (cleared first): that row, then each following row while the row
/// before it ends in a soft wrap (`Flags::WRAPLINE` on its last column), up to
/// [`MAX_LOGICAL_ROWS`]. A hard line break never joins, so text a program
/// wrapped itself is not stitched together. `pos_of_byte` gets, per UTF-8 byte,
/// the index into `lines` and the grid column it came from.
pub fn logical_line_into(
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
        .is_some_and(|&line| soft_wraps(grid, line - 1, cols));
    let mut index = first;
    let mut wrapped = false;
    while index < lines.len() {
        let line = lines[index];
        let row = index;
        append_row(grid, line, cols, text, &mut |c| pos_of_byte.push((row, c)));
        index += 1;
        wrapped = soft_wraps(grid, line, cols);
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

/// Like [`row_text_into`] but *appends* only the text (no column map) to `out` —
/// for callers that just need the characters (e.g. the agent screen scrape).
/// Combining marks are appended after each base char, identically to
/// [`row_text_into`], so the scrape preserves accented / ZWJ graphemes.
pub fn append_row_text(grid: &Grid<Cell>, line: i32, cols: usize, out: &mut String) {
    append_row(grid, line, cols, out, &mut |_| {});
}

/// The viewport row the text cursor is drawn on: `None` while a program
/// hides it (DEC ?25, `cursor_visible` false) or the view is scrolled back
/// far enough that its row is out of view.
pub fn visible_cursor_row(grid: &Grid<Cell>, cursor_visible: bool) -> Option<usize> {
    let row = grid.cursor.point.line.0 + grid.display_offset() as i32;
    (cursor_visible && (0..grid.screen_lines() as i32).contains(&row)).then_some(row as usize)
}

/// The viewport's text as assistive technology reads it: rows joined by
/// `\n`, trailing blank rows dropped, each row right-trimmed except that the
/// row holding a visible cursor keeps the blanks before it.
///
/// A screen reader echoes typing by matching each text insertion to the key
/// just pressed. With every row trimmed, a typed space changed nothing until
/// the next character arrived with it (`" e"`), so the reader took both for
/// program output and read fragments aloud. Keeping the cursor row's blanks
/// makes a typed space its own one-character insertion, as other Linux
/// terminals report it. A hidden cursor (full-screen programs) or one
/// scrolled out of view leaves every row trimmed.
pub fn accessible_viewport_text(grid: &Grid<Cell>, cursor_visible: bool) -> String {
    let cols = grid.columns();
    let rows = grid.screen_lines() as i32;
    let offset = grid.display_offset() as i32;
    let cursor = grid.cursor.point;
    let cursor_row = visible_cursor_row(grid, cursor_visible).map(|row| row as i32);
    let mut text = String::with_capacity(rows.max(0) as usize * (cols + 1));
    let mut columns = Vec::with_capacity(cols);
    // Bytes through the last row that has anything to read.
    let mut kept = 0;
    let _ = grid.visit_rows(Line(-offset)..Line(rows - offset), |line, cells| {
        let row = line.0 + offset;
        if row > 0 {
            text.push('\n');
        }
        let start = text.len();
        columns.clear();
        append_row_cells(cells, cols, &mut text, &mut |c| columns.push(c));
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
        ControlFlow::<()>::Continue(())
    });
    text.truncate(kept);
    text
}

/// Right-trimmed grid rows in [first, end), joined within a UTF-8 byte cap.
/// Returns a retained prefix, itself right-trimmed, and whether any text was
/// omitted. Blanks and blank rows past the cap, which trimming would drop
/// anyway, are not omitted text.
pub fn rows_text_bounded(grid: &Grid<Cell>, first: i32, end: i32, cap: usize) -> (String, bool) {
    let mut out = String::with_capacity(cap);
    // Breaks with the first row the cap left out, or with `None` when it cut
    // text off within a row.
    let cut = grid.visit_rows(Line(first)..Line(end), |line, row| {
        if line.0 != first {
            if out.len() == cap {
                return ControlFlow::Break(Some(line));
            }
            out.push('\n');
        }
        let mut trimmed_end = out.len();
        let mut overflow = false;
        for column in 0..grid.columns() {
            let cell = &row[Column(column)];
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
                    return ControlFlow::Break(None);
                } else {
                    // Whitespace beyond the cap can still be trimmed at row end.
                    overflow = true;
                }
            }
        }
        out.truncate(trimmed_end);
        ControlFlow::Continue(())
    });
    let omitted = match cut {
        ControlFlow::Continue(()) => false,
        ControlFlow::Break(None) => true,
        // The newline does not fit. Rows that trim to nothing would have
        // added only newlines, which are not text left out.
        ControlFlow::Break(Some(line)) => grid
            .visit_rows(line..Line(end), |_, row| {
                if row_keeps_text(row, grid.columns()) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .is_break(),
    };
    (out, omitted)
}

/// Whether `row`, of `columns` cells, keeps any text once right-trimmed.
fn row_keeps_text(row: &Row<Cell>, columns: usize) -> bool {
    (0..columns).any(|column| {
        let cell = &row[Column(column)];
        if is_spacer(cell.flags) {
            return false;
        }
        let (base, marks) =
            crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
        !base.is_whitespace() || marks.iter().any(|mark| !mark.is_whitespace())
    })
}

#[cfg(test)]
pub(crate) mod legacy_readers;

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Point;
    use alacritty_terminal::term::{Config, Term, test::TermSize};
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn grid_motion_preserves_columns_across_scrollback() {
        use alacritty_terminal::index::Boundary;
        let mut grid: Grid<Cell> = Grid::new(2, 2, 1);
        grid.scroll_up(&(Line(0)..Line(2)), 1);
        let first = Point::new(Line(-1), Column(0));
        let next = Point::new(Line(-1), Column(1));
        assert_eq!(first.sub(&grid, Boundary::Grid, 1), first);
        assert_eq!(first.add(&grid, Boundary::Grid, 1), next);
        assert_eq!(
            Point::new(Line(1), Column(0)).sub(&grid, Boundary::Grid, 3),
            next
        );
    }

    /// Each typed character, a space included, reaches a screen reader as
    /// its own insertion at the end of the cursor's row; rows the cursor
    /// left, a hidden cursor and a cursor scrolled out of view keep the
    /// trimmed text.
    #[test]
    fn accessible_text_keeps_the_blanks_typed_before_the_cursor() {
        use alacritty_terminal::grid::Scroll;
        let mut term = Term::new(Config::default(), &TermSize::new(20, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        let mut feed =
            |term: &mut Term<VoidListener>, bytes: &str| parser.advance(term, bytes.as_bytes());
        let text = |term: &Term<VoidListener>| accessible_viewport_text(term.grid(), true);

        assert_eq!(text(&term), "", "an empty screen");
        feed(&mut term, "$ ");
        assert_eq!(text(&term), "$ ", "the prompt's trailing blank");
        let mut heard = text(&term);
        for key in ["e", "c", "h", "o", " ", "h", "i", " "] {
            feed(&mut term, key);
            let now = text(&term);
            assert_eq!(
                now.strip_prefix(heard.as_str()),
                Some(key),
                "typing {key:?} inserts exactly it after {heard:?}"
            );
            heard = now;
        }

        feed(&mut term, "\r\nhi\r\n$ ");
        assert_eq!(
            text(&term),
            "$ echo hi\nhi\n$ ",
            "rows the cursor left are trimmed"
        );
        assert_eq!(
            accessible_viewport_text(term.grid(), false),
            "$ echo hi\nhi\n$",
            "a hidden cursor keeps no blanks"
        );

        feed(&mut term, "\r\n");
        assert_eq!(
            text(&term),
            "$ echo hi\nhi\n$",
            "a blank cursor row at column 0 adds nothing"
        );

        feed(&mut term, "世 ");
        assert_eq!(
            text(&term),
            "$ echo hi\nhi\n$\n世 ",
            "a wide glyph's spacer is no blank"
        );

        feed(&mut term, "\r\n1\r\n2\r\n$ ");
        assert_eq!(text(&term), "世\n1\n2\n$ ");
        term.scroll_display(Scroll::Delta(1));
        assert_eq!(
            text(&term),
            "$\n世\n1\n2",
            "a cursor scrolled out of view keeps no blanks"
        );
    }

    /// The cursor's viewport row follows the view as it scrolls back, and is
    /// gone while a program hides the cursor or the view leaves its row.
    #[test]
    fn visible_cursor_row_follows_the_view_and_dec_25() {
        use alacritty_terminal::grid::Scroll;
        use alacritty_terminal::term::TermMode;
        let mut term = Term::new(Config::default(), &TermSize::new(20, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        let mut feed =
            |term: &mut Term<VoidListener>, bytes: &str| parser.advance(term, bytes.as_bytes());
        let row = |term: &Term<VoidListener>| {
            visible_cursor_row(term.grid(), term.mode().contains(TermMode::SHOW_CURSOR))
        };
        assert_eq!(row(&term), Some(0));
        feed(&mut term, "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n$ ");
        assert_eq!(row(&term), Some(3), "the prompt on the bottom row");
        term.scroll_display(Scroll::Delta(1));
        assert_eq!(row(&term), None, "scrolled back past the cursor's row");
        term.scroll_display(Scroll::Bottom);
        feed(&mut term, "\x1b[2;5H");
        assert_eq!(row(&term), Some(1));
        term.scroll_display(Scroll::Delta(2));
        assert_eq!(row(&term), Some(3), "scrolled back two rows, still in view");
        term.scroll_display(Scroll::Delta(1));
        assert_eq!(row(&term), None);
        term.scroll_display(Scroll::Bottom);
        feed(&mut term, "\x1b[?25l");
        assert_eq!(row(&term), None, "hidden by DEC ?25");
        feed(&mut term, "\x1b[?25h");
        assert_eq!(row(&term), Some(1));
    }

    /// A screen reader hears output once, as the cursor leaves it: never the
    /// prompt row it is on, never what was typed there before Enter, and a
    /// count rather than the text of a flood.
    #[test]
    fn new_output_is_what_the_cursor_left_since_last_time() {
        let (mut term, mut parser, mut history) = output_reader(30, 5);
        let mut feed =
            |term: &mut Term<VoidListener>, bytes: &str| parser.advance(term, bytes.as_bytes());

        feed(&mut term, "$ ");
        let (_, output) = history.read(term.output_snapshot(), None, None);
        assert_eq!(output, NewOutput::Lines(vec![]));
        feed(&mut term, "echo hi");
        let (seen, output) = history.read(term.output_snapshot(), None, None);
        assert_eq!(output, NewOutput::Lines(vec![]), "typing on the prompt row");
        feed(&mut term, "\r\nhi\r\nthere\r\n$ ");
        let (seen, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(
            output,
            NewOutput::Lines(vec!["hi".into(), "there".into()]),
            "the output, not the command typed before Enter"
        );
        let (seen, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec![]), "heard once");

        // Scrolling past the screen keeps counting rows.
        let input = term.mark_cursor_line();
        feed(&mut term, "\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n$ ");
        let (seen, output) = history.read(term.output_snapshot(), Some(seen), Some(input));
        assert_eq!(
            output,
            NewOutput::Lines((1..=6).map(|n| n.to_string()).collect())
        );

        // Clearing moves the cursor up: nothing new.
        feed(&mut term, "\x1b[H\x1b[2J$ ");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec![]));

        // A command entered on a row that its last update caught half-typed:
        // the rest of that row is input, not output.
        feed(&mut term, "echo par");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        feed(&mut term, "tial");
        let input = term.mark_cursor_line();
        feed(&mut term, "\r\npartial\r\n$ ");
        let (seen, output) = history.read(term.output_snapshot(), Some(seen), Some(input));
        assert_eq!(output, NewOutput::Lines(vec!["partial".into()]));

        let flood: String = (0..300).map(|n| format!("{n}\r\n")).collect();
        feed(&mut term, &flood);
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Many(300));
    }

    fn output_reader(
        columns: usize,
        lines: usize,
    ) -> (Term<VoidListener>, Processor, OutputHistory) {
        let term = Term::new(
            Default::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        (term, Processor::new(), OutputHistory::default())
    }

    #[test]
    fn reflow_counts_only_new_rows_in_a_large_batch() {
        for count in [1, OUTPUT_READ_ROWS + 1] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, &vec![b'x'; OUTPUT_READ_ROWS as usize * 4 - 1]);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(4, 4));
            let text = if count == 1 {
                "ok\r\n".to_owned()
            } else {
                "!\r\n".repeat(count as usize)
            };
            parser.advance(&mut term, text.as_bytes());
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            let expected = if count == 1 {
                NewOutput::Lines(vec!["o".into(), "k".into()])
            } else {
                NewOutput::Many(count)
            };
            assert_eq!(output, expected);
        }
    }

    #[test]
    fn unfinished_and_blank_rows_do_not_count_toward_the_output_limit() {
        let limit = OUTPUT_READ_ROWS as usize;
        for (initial, write, remaining) in [
            ("", "prompt$ \x1b[2J", limit),
            ("OK secret", "\x1b[HXX tail extra\x1b[2J", limit),
            ("", "a\r\nwip\x1b[H\x1b[2J", limit - 1),
            ("", "\r\n", limit),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            parser.advance(&mut term, &b"a\r\n".repeat(remaining));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["a".into(); limit]), "{write:?}");
        }
    }

    #[test]
    fn distant_replies_count_toward_the_output_limit() {
        for (height, start, replies) in [(402, "", 401), (402, "\x1b[201H", 201), (4, "", 201)] {
            let (mut term, mut parser, mut history) = output_reader(40, height);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, start.as_bytes());
            parser.advance(&mut term, &b"a\r\n".repeat(replies));
            term.resize(TermSize::new(40, 402));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Many(replies as u64));
        }
    }

    #[test]
    fn a_distant_edit_survives_a_refresh_before_an_untouched_gap() {
        for pauses in [
            &[][..],
            &["\x1b[H"],
            &["\x1b[100H"],
            &["\x1b[199H", "\x1b[H"],
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 403);
            parser.advance(&mut term, b"\x1b[202Hold\x1b[H");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[201Ha\x1b[203H");
            parser.advance(&mut term, &b"a\r\n".repeat(200));
            for pause in pauses {
                parser.advance(&mut term, pause.as_bytes());
                (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            }
            if !pauses.is_empty() {
                parser.advance(&mut term, b"\x1b[403H");
            }
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Many(201));
        }
    }

    fn focused_reader(height: usize, initial: &str) -> impl FnMut(&str) -> NewOutput {
        let (mut term, mut parser, mut history) = output_reader(40, height);
        parser.advance(&mut term, initial.as_bytes());
        let (mut seen, _) = history.read(term.output_snapshot(), None, None);
        move |write| {
            parser.advance(&mut term, write.as_bytes());
            let (next, out) = history.read(term.output_snapshot(), Some(seen), None);
            seen = next;
            out
        }
    }

    #[test]
    fn a_full_window_keeps_the_tail_exposed_by_scrolling() {
        let mut read = focused_reader(400, "");
        let replies = "a\r\n".repeat(400) + "tail\r\n\x1b[H";
        assert_eq!(read(&replies), NewOutput::Lines(vec!["a".into(); 2]));
        let mut expected = vec!["a".into(); 199];
        assert_eq!(read("\x1b[200H"), NewOutput::Lines(expected.clone()));
        expected.push("tail".into());
        assert_eq!(read("\x1b[400H"), NewOutput::Lines(expected));
    }

    #[test]
    fn moving_above_a_full_window_keeps_the_first_reply() {
        let replies = format!("\x1b[206HLOST\x1b[211H{}\x1b[6H", "a\r\n".repeat(200));
        let lost = NewOutput::Lines(vec!["LOST".into()]);
        for (pause, finish, expected) in [
            ("", "\x1b[207H", &lost),
            ("\x1b[206H", "\r\n", &lost),
            ("", "\x1b[411H", &NewOutput::Many(201)),
        ] {
            let mut read = focused_reader(415, "");
            read("\x1b[11H");
            read(&replies);
            if !pause.is_empty() {
                assert_eq!(read(pause), NewOutput::Lines(vec![]));
            }
            assert_eq!(&read(finish), expected);
        }
    }

    #[test]
    fn a_refresh_keeps_edits_after_the_last_saved_range() {
        let edits: String = (201..=1001)
            .step_by(2)
            .map(|line| format!("\x1b[{line}Ha"))
            .collect();
        for (jump, next) in [
            ("\x1b[601H", "\x1b[602;4H"),
            ("\x1b[600;1005r\x1b[S\x1b[r\x1b[600H", "\r\n"),
        ] {
            let mut read = focused_reader(1005, "\x1b[602Hold\x1b[H");
            read(&format!("{edits}\x1b[H"));
            assert_eq!(read(jump), NewOutput::Lines(vec!["a".into(); 200]));
            assert_eq!(read(next), NewOutput::Lines(vec!["a".into()]));
            assert_eq!(read("\r\n"), NewOutput::Lines(vec![]));
        }
        for (scroll, count) in [(0, 303), (300, 501)] {
            let (mut term, mut parser, mut history) = output_reader(40, 1005);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("{edits}\x1b[1005H").as_bytes());
            parser.advance(&mut term, &b"\r\n".repeat(scroll));
            term.resize(TermSize::new(40, 200));
            parser.advance(&mut term, b"\x1b[H");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Many(count));
        }

        let mut read = focused_reader(1005, "");
        read(&format!("{edits}\x1b[H"));
        assert_eq!(
            read("\x1b[1;800r\x1b[250S\x1b[r"),
            NewOutput::Lines(vec!["a".into(); 25])
        );
    }

    #[test]
    fn resizing_keeps_an_evicted_edit_in_history() {
        for narrow in [false, true] {
            let (mut term, mut parser, mut history) = output_reader(40, 600);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[202HLOST");
            if narrow {
                let rows = format!("\r\n{}", "x".repeat(40)).repeat(200);
                parser.advance(&mut term, rows.as_bytes());
                parser.advance(&mut term, b"\x1b[H");
                term.resize(TermSize::new(4, 600));
                term.resize(TermSize::new(40, 600));
                parser.advance(&mut term, b"\x1b[203H");
            } else {
                parser.advance(&mut term, &b"\r\na".repeat(200));
                parser.advance(&mut term, b"\x1b[203H\x1b[J\x1b[600H");
                parser.advance(&mut term, &b"\r\n".repeat(202));
                term.resize(TermSize::new(40, 200));
                parser.advance(&mut term, b"\x1b[H");
            }
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["LOST".into()]));
        }
    }

    #[test]
    fn evicting_an_edit_after_narrowing_keeps_it_unread() {
        let (mut term, mut parser, mut history) = output_reader(40, 600);
        let rows = ("x".repeat(40) + "\r\n").repeat(165);
        parser.advance(&mut term, format!("\x1b[404H{rows}\x1b[H").as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[202HLOST\x1b[H");
        term.resize(TermSize::new(4, 600));
        for row in 1..=201 {
            parser.advance(&mut term, format!("\x1b[{row}He").as_bytes());
        }
        term.resize(TermSize::new(40, 600));
        parser.advance(&mut term, b"\x1b[203H");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["LOST".into()]));
    }

    #[test]
    fn narrowing_again_keeps_an_evicted_edit_above_the_saved_rows() {
        let (mut term, mut parser, mut history) = output_reader(200, 500);
        let initial = ("a".repeat(20) + "\r\n").repeat(210)
            + &("v".repeat(200) + "\r\n").repeat(90)
            + "\x1b[H";
        parser.advance(&mut term, initial.as_bytes());
        history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[210HN\x1b[301H");
        parser.advance(&mut term, &b"z\r\n".repeat(199));
        parser.advance(&mut term, b"z\x1b[H");
        term.resize(TermSize::new(20, 500));
        parser.advance(&mut term, b"\x1b[301;500r\x1b[199S\x1b[S");
        term.resize(TermSize::new(4, 500));
        let blank = cell_hash(&Cell::default());
        term.output_snapshot()
            .read(true, blank, previous_row, |grid, saved| {
                assert!(!saved.untouched(1049));
                assert!(saved.untouched(grid.cursor_row()));
            });
    }

    #[test]
    fn scrolling_a_full_window_moves_edits_evicted_by_the_scroll() {
        let mut edits = String::new();
        for line in (412..=1210).step_by(2) {
            let text = if line == 812 { "LOST" } else { "a" };
            edits.push_str(&format!("\x1b[{line}H{text}"));
        }
        edits.push_str("\x1b[16He\x1b[2;1210r\x1b[10S\x1b[r");
        let mut read = focused_reader(1210, "\x1b[211H");
        assert_eq!(read(&format!("{edits}\x1b[803H")), NewOutput::Many(201));
        let mut read = focused_reader(1210, "\x1b[211H");
        assert_eq!(
            read(&format!("{edits}\x1b[802H")),
            NewOutput::Lines(vec!["a".into(); 200])
        );
        assert_eq!(read("\r\n"), NewOutput::Lines(vec!["LOST".into()]));
    }

    #[test]
    fn narrowing_past_a_submitted_blank_line_keeps_status_rows_silent() {
        let initial = "x".repeat(30) + &"\r\nold".repeat(405) + "\x1b[H";
        for jump in [b"\x1b[211H", b"\x1b[408H"] {
            let (mut term, mut parser, mut history) = output_reader(40, 410);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[410H");
            term.mark_cursor_line();
            parser.advance(&mut term, b"\x1b[1;31H");
            let input = term.mark_cursor_line();
            term.resize(TermSize::new(10, 410));
            parser.advance(&mut term, jump);
            let end = term.grid().marked_line_end(input);
            let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(out, NewOutput::Lines(vec![]));
        }
    }

    #[test]
    fn evicted_edits_entering_the_window_stay_unread() {
        let wrapped = "s".repeat(42) + "\x1b[H";
        for (initial, reply, scroll, width, line) in [
            ("", "a", "\x1b[2;403r\x1b[S\x1b[r", 40, 200),
            (wrapped.as_str(), "a", "", 80, 200),
            ("", "12345678a", "", 8, 602),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 650);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let replies = format!("{reply}\r\n").repeat(201);
            parser.advance(
                &mut term,
                format!("\x1b[201H{replies}\x1b[H{scroll}").as_bytes(),
            );
            term.resize(TermSize::new(width, 650));
            parser.advance(&mut term, format!("\x1b[{line}H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["a".into()]));
        }
    }

    #[test]
    fn a_jump_over_untouched_rows_does_not_count_as_a_burst() {
        for (height, replies) in [(205, 198), (402, 0), (1005, 0)] {
            let (mut term, mut parser, mut history) = output_reader(40, height);
            parser.advance(&mut term, &b"old\r\n".repeat(height - 1));
            parser.advance(&mut term, b"old\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{height}H").as_bytes());
            if replies > 0 {
                parser.advance(&mut term, b"\r\n");
                parser.advance(&mut term, &b"a\r\n".repeat(replies));
            }
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["a".into(); replies]));
        }
    }

    #[test]
    fn widening_keeps_a_reply_on_a_blank_continuation() {
        let (mut term, mut parser, mut history) = output_reader(4, 4);
        parser.advance(&mut term, b"abcd \x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"X\x1b[2;2HOK\r\n");
        term.resize(TermSize::new(5, 4));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["Xbcd".into(), "OK".into()]));
    }

    #[test]
    fn widening_history_above_the_reader_keeps_status_rows_quiet() {
        let initial = ("a".repeat(400) + "\r\n").repeat(10)
            + &"\r\n".repeat(200)
            + &["keep"; 10].join("\r\n")
            + "\x1b[H";
        let scroll = "\r\n".repeat(210);
        for (erase, want) in [("", "Eeep"), ("\x1b[K", "E")] {
            let (mut term, mut parser, mut history) = output_reader(4, 210);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let edit = format!("\x1b[206;1HE{erase}\x1b[210H{scroll}OK{scroll}\x1b[H");
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(100, 210));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![want.into(), "OK".into()]));
        }
    }

    #[test]
    fn widening_after_a_scroll_keeps_the_new_reply() {
        let (mut term, mut parser, mut history) = output_reader(4, 250);
        let initial = "a".repeat(796) + "\x1b[201H" + &" ".repeat(196) + "\x1b[H";
        parser.advance(&mut term, initial.as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let scroll = "\r\n".repeat(206);
        parser.advance(&mut term, format!("\x1b[250H{scroll}OK\r\n").as_bytes());
        term.resize(TermSize::new(80, 250));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["OK".into()]));
    }

    #[test]
    fn resizing_after_a_burst_does_not_count_older_lines() {
        let count = OUTPUT_READ_ROWS + 1;
        let long = "x".repeat(OUTPUT_READ_ROWS as usize * 8 + 1);
        for (from, widths, rows, typed, echo) in [
            (40, &[41][..], 1, "", ""),
            (8, &[4], 2, "", ""),
            (4, &[8], 1, "", ""),
            (8, &[4], 2, "echo go", "\r\n"),
            (4, &[8], 1, "echo go", "\r\n"),
            (4, &[8], 1, "pwd", "\x1b[T\r\n"),
            (8, &[], 1, &long, "\x1b[T\r\n"),
            (8, &[4], 2, "echo abctail", "\x1b[A\r\n"),
            (4, &[3, 8], 1, "echo abctail", "\x1b[A\x1b[K\r\n"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(from, 4);
            parser.advance(&mut term, &b"alpha\r\n".repeat(50));
            parser.advance(&mut term, typed.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = (!typed.is_empty()).then(|| term.mark_cursor_line());
            parser.advance(&mut term, echo.as_bytes());
            parser.advance(&mut term, &b"burst\r\n".repeat(count as usize));
            for &width in widths {
                term.resize(TermSize::new(width, 4));
            }
            let end = input.map(|row| term.grid().marked_line_end(row));
            let (_, output) = history.read(term.output_snapshot(), Some(seen), end);
            assert_eq!(output, NewOutput::Many(count * rows));
        }
    }

    #[test]
    fn reflow_keeps_the_unread_part_of_a_long_line() {
        let irregular = "abcdefg界\x1b[2;4r\x1b[S\x1b[r\x1b[2;1Hx";
        for (from, to, text, prefix, rows) in [
            (16, 8, "", 0, 201),
            (7, 11, "aaaaaaaa", 8, 181),
            (7, 11, "aaaaaaaa", 8, 201),
            (8, 16, irregular, 8, 134),
            (8, 11, irregular, 8, 196),
        ] {
            let (mut term, mut parser, mut history) = output_reader(from, 4);
            parser.advance(&mut term, text.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let len = rows * to - prefix;
            parser.advance(&mut term, &vec![b'b'; len + 1]);
            term.resize(TermSize::new(to, 4));
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            if rows > OUTPUT_READ_ROWS as usize {
                assert_eq!(output, NewOutput::Many(rows as u64));
            } else {
                let NewOutput::Lines(lines) = output else {
                    panic!("expected lines")
                };
                assert_eq!(lines.len(), rows);
                assert_eq!(lines.concat(), "b".repeat(len));
            }
        }
    }

    #[test]
    fn wrapping_between_resizes_does_not_replay_an_old_paragraph() {
        let (mut term, mut parser, mut history) = output_reader(8, 4);
        parser.advance(
            &mut term,
            &b"xxxxxxxx".repeat(OUTPUT_READ_ROWS as usize + 1),
        );
        parser.advance(&mut term, b"\r\nbravo");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(16, 4));
        parser.advance(&mut term, b"\x1b[A12345678901234567");
        term.resize(TermSize::new(17, 4));
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec![]));
    }

    #[test]
    fn a_long_wrapped_line_does_not_become_new_output_on_resize() {
        for (widths, tail, motion) in [
            (&[6][..], "x", ""),
            (&[16], "x", ""),
            (&[12], "abcdef   ", ""),
            (&[4], "abc", "\x1b[3C"),
            (&[7, 13, 5], "abcdef   ", ""),
            (&[11, 6, 17], "abc", "\x1b[5C"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, &vec![b'x'; (OUTPUT_READ_ROWS as usize + 1) * 8]);
            parser.advance(&mut term, tail.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, motion.as_bytes());
            for &width in widths {
                term.resize(TermSize::new(width, 4));
            }
            let (seen, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b"ok\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec!["ok".into()]));
        }
    }

    #[test]
    fn resizing_after_a_write_does_not_replay_a_scrolled_status_line() {
        for (row, edit, scroll, expected) in [
            (2, "!", "\x1b[T", vec![]),
            (2, "\x1b[2;6H\x1b[K\x1b[3;6H", "\x1b[T", vec![]),
            (2, "\x1b[2;6H\x1b[0\"q\x1b[?K\x1b[3;6H", "\x1b[T", vec![]),
            (2, "\x1b[Hty\x1b[3;6H!", "\x1b[T", vec![]),
            (1, "!", "\x1b[T\x1b[T", vec![]),
            (
                1,
                "\x1b[Hfresh\x1b[3;6H!",
                "\x1b[T\x1b[T",
                vec!["fresh".into()],
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, b"first\r\nalpha\r\nbravo");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{row}HXXXXX\x1b[3;6H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(41, 4));
            parser.advance(&mut term, scroll.as_bytes());
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(expected));
        }
    }

    #[test]
    fn scrolling_a_repaint_past_the_reader_only_reads_replaced_echoes() {
        for (edit, echo) in [
            ("\x1b[1;6H\x1b[P", false),
            ("\x1b[1;6H\x1b[@", false),
            ("\x1b[1;6;1;40$z", false),
            ("\x1b[1;1;1;40${", false),
            ("\x1b[1;1;1;5;1$r", false),
            ("\x1b[1;1;1;5;1$t", false),
            ("\x1b[32;1;6;1;40$x", false),
            ("\x1b[88;1;1;1;5$x", false),
            ("\x1b[1;1;1;5;1;1;1;1$v", false),
            ("\x1b[1;6H ", false),
            ("\x1b[HX", false),
            ("\x1b[HXXXXX", false),
            ("\x1b[H\t", false),
            ("\x1b[HXXXXX", true),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, b"alpha\r\nbravo");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[H\x1b[1\"qXXXXX\x1b[0\"q");
            let input = echo.then(|| term.mark_cursor_line());
            parser.advance(&mut term, b"\x1b[2;6H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), input);
            parser.advance(&mut term, edit.as_bytes());
            parser.advance(&mut term, b"\x1b[2;6H\x1b[T\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let want = if echo { vec!["XXXXX".into()] } else { vec![] };
            assert_eq!(out, NewOutput::Lines(want), "{edit:?} {echo}");
        }
    }

    #[test]
    fn rectangle_edits_keep_matching_columns_silent() {
        for (initial, edit, expected) in [
            ("\x1b[2Hfoo\x1b[HfooX", "\x1b[2;1;2;4;1;1;1;1$v", ""),
            ("\x1b[2Hfoo\x1b[Hfoo界", "\x1b[2;1;2;4;1;1;1;1$v", ""),
            ("fooX", "\x1b[111;1;2;1;4$x", "o"),
            ("aaaX", "\x1b[97;1;1;1;4$x\x1b[32;1;4;1;4$x", ""),
        ] {
            let out = focused_reader(4, initial)(&format!("{edit}\r\n"));
            assert_eq!(
                out,
                NewOutput::Lines(expected.lines().map(String::from).collect()),
                "{edit:?}"
            );
        }
    }

    #[test]
    fn rectangle_edits_at_the_margin_keep_wrapped_text_silent() {
        for (edit, width, expected) in [
            ("1;4;1;4$z", 8, ""),
            ("1;4;1;4${", 8, ""),
            ("88;1;4;1;4$x", 2, "X"),
            ("88;1;4;1;4$x", 8, "X"),
            ("2;1;2;1;1;1;4;1$v", 2, "1"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, b"abcd1234\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{edit}\x1b[2;5H\r\n").as_bytes());
            term.resize(TermSize::new(width, 4));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(expected.lines().map(String::from).collect()),
                "{edit}"
            );
        }
        let out = after_distant_reflow(4, 206, "abcd1234", "\x1b[1;4;1;4$z", 8, "\x1b[H");
        assert_eq!(out, NewOutput::Lines(vec![]));
        let out = after_distant_reflow(4, 206, "abc界12", "\x1b[88;1;4;1;4$x", 8, "\x1b[H");
        assert_eq!(out, NewOutput::Lines(vec!["X".into()]));
    }

    #[test]
    fn a_rectangle_between_resizes_keeps_the_row_above_silent() {
        let narrowed = &[("x\x1b[3Hai", 4), ("\x1b[88;3;4;3;4$x", 5)][..];
        let distant = &[("\x1b[2;2HAB", 4), ("\x1b[88;3;4;3;4$x", 4)][..];
        let gap = &[("\x1b[2;5HAB", 7), ("\x1b[88;2;7;2;7$x\x1b[2;4HC", 7)][..];
        let erased = &[("\x1b[88;2;3;2;3$x\x1b[X", 4), ("\x1b[88;1;4;1;4$x", 4)][..];
        let replaced = &[("\x1b[2;3HY\x1b[88;2;3;2;4$x\x1b[3Hai", 5)][..];
        for (width, initial, writes, expected) in [
            (8, "\r\nab12cd3456\x1b[H", narrowed, "x\nd3Xai"),
            (8, "\r\nab12c 3456\x1b[H", narrowed, "x\n3Xai"),
            (4, "1234a bc56\x1b[H", replaced, "XXai"),
            (9, "abcdefghijklmnop\r\n\x1b[2H", distant, "jAX"),
            (5, "abcdefghijk\r\no\r\n\r\n\x1b[2H", gap, "C  XAB"),
            (3, "abcdefg\x1b[2;3H", erased, "X"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 5);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            for &(write, width) in writes {
                parser.advance(&mut term, write.as_bytes());
                term.resize(TermSize::new(width, 5));
            }
            parser.advance(&mut term, b"\x1b[5H\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let expected = expected.lines().map(str::to_owned).collect();
            assert_eq!(out, NewOutput::Lines(expected), "{initial:?}");
        }
    }

    #[test]
    fn editing_inside_a_rectangle_keeps_its_stop_at_the_margin() {
        for (edit, width, finish) in [
            ("\x1b[2G\x1b[X", 8, "\r\n"),
            ("\x1b[2G ", 4, "\x1b[2;1Hmail\r\n"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, b"abcdmail\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[88;1;4;1;4$x");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(width, 4));
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["cX".into()]), "{edit:?}");
        }
    }

    #[test]
    fn shifting_inside_margins_preserves_a_distant_wide_wrap() {
        for shift in ["P", "@"] {
            let edit = format!("\x1b[?69h\x1b[1;3s\x1b[H\x1b[1{shift}\x1b[999B");
            let out = after_distant_reflow(4, 206, "abc界12", &edit, 8, "\x1b[H");
            assert_eq!(out, NewOutput::Lines(vec![]), "{shift}");
        }
    }

    #[test]
    fn matching_margin_scrolls_move_the_read_prefix_with_the_text() {
        let matching = "1111\r\n1111      foo bar baz\x1b[2;15H";
        let finish_edit = "\x1b[2;18H\r\n";
        for (initial, write, scroll, finish, want) in [
            (matching, "\x1b[3XNEW", "T", finish_edit, "NEW baz"),
            (
                matching,
                "\x1b[3XNEW\x1b[1;20HZ",
                "T",
                finish_edit,
                "NEW baz",
            ),
            (
                "\x1b[2;11Hfoo bar baz\x1b[2;15H",
                "\x1b[3XNEW",
                "T",
                finish_edit,
                "NEW baz",
            ),
            ("alpha\r\nbravo\x1b[H", "bravo", "T", "\x1b[3H", "bravo"),
            (
                "bravo\r\nalpha\x1b[H",
                "\x1b[2Hbravo\x1b[H",
                "S",
                "\r\n",
                "bravo",
            ),
            ("alpha\r\nbravo\x1b[H", "\x1b[2Kbravo", "S", "\r\n", ""),
            (
                "alpha\r\nXXXXX\r\nbravo",
                "\x1b[HXXXXX",
                "1;2r\x1b[T",
                "\x1b[r\x1b[3;6H\x1b[T\r\n",
                "XXXXX",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let text = format!("{write}\x1b[?69h\x1b[1;10s\x1b[{scroll}\x1b[?69l{finish}");
            parser.advance(&mut term, text.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(want.lines().map(str::to_owned).collect()),
                "{text:?}"
            );
        }
    }

    fn check_repaint(initial: &str, writes: &[&str], finish: &str, want: &str) {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        parser.advance(&mut term, initial.as_bytes());
        let (mut seen, _) = history.read(term.output_snapshot(), None, None);
        for write in writes {
            parser.advance(&mut term, write.as_bytes());
            let (next, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            seen = next;
        }
        parser.advance(&mut term, format!("{finish}\r\n").as_bytes());
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![want.into()]), "{writes:?}");
    }

    #[test]
    fn a_refresh_between_a_repaint_and_its_accent_keeps_the_original_prefix() {
        let cafe = "Cafe\u{301}";
        for (write, finish, want) in [
            ("\rCafe", "\u{301} ready", "ready"),
            (" ready\rCafe", "\u{301}", "ready"),
            ("\rCafe", "\u{300} ready", "Cafe\u{300} ready"),
            ("\rCafe", " ready", "Cafe ready"),
            ("\rCafe\r", "Cafe\u{301} ready", "Cafe\u{301} ready"),
        ] {
            check_repaint(cafe, &[write], finish, want);
        }
        let result = "Cafe\u{301} ready";
        check_repaint(cafe, &["\rCafe", "\r"], result, result);
    }

    #[test]
    fn canceling_a_background_repaint_reads_only_new_text() {
        for (initial, paint, finish, want) in [
            ("Cafe\u{301}", "\rCafe", "\r\n", ""),
            ("A\u{301}", "\rA", "\rA\r\n", ""),
            ("A\u{301}", "\rA", "\rA\u{301}\r\n", "A\u{301}"),
            ("\x1b[40GAx\u{301}", "\rx", "\r\n", ""),
            ("\x1b[?2027h⌚\u{fe0e}f", "\r⌚", "\r f\r\n", "f"),
            ("\x1b[?2027h⌚\u{fe0e}f", "\r⌚", "\r fz\r\n", "fz"),
            ("\x1b[?2027h⌚\u{fe0e}界", "\r⌚", "\r 界\r\n", "界"),
            ("\x1b[?2027h⌚\u{fe0e}界", "\r⌚", "\r 界z\r\n", "界z"),
            (
                "\x1b[?2027h\x1b[38G⌚\u{fe0e}界x\x1b[1;38H",
                "⌚",
                "\u{fe0e}界\r\n",
                "⌚\u{fe0e}界",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, initial.as_bytes());
            history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, paint.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(want.lines().map(str::to_owned).collect())
            );
        }
    }

    #[test]
    fn a_background_refresh_keeps_only_the_pending_grapheme() {
        for (initial, paint, finish) in [
            ("Cafe\u{301}", "\rCafe", "\u{301} "),
            ("Cafe\u{301}", "\rCafe", " "),
            ("Olde\u{301}", "\rCafe", "\u{301} "),
            ("", "Cafe\u{301}\rCafe", "\u{301} "),
            ("Ca", "fe\u{301}\rCafe", "\u{301} "),
            ("\x1b[?2027h❤\u{fe0f}", "\r❤", "\u{fe0f} "),
            ("\x1b[?2027h⌚\u{fe0e}界", "\r⌚", "\u{fe0e}界 "),
            ("\x1b[?2027h⌚\u{fe0e}", "\r⌚", "\u{fe0e}"),
            ("", "\x1b[?2027h⌚\u{fe0e}\r⌚", "\u{fe0e}"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, initial.as_bytes());
            history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, paint.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("{finish}ready\r\n").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["ready".into()]), "{paint:?}");
        }
    }

    #[test]
    fn returning_to_column_zero_ends_a_combining_repaint() {
        let result = "E\u{301}clair ready";
        check_repaint("E\u{301}clair", &["\rE"], "\u{301}clair ready", "ready");
        check_repaint("E\u{301}clair", &["\rE\r"], result, result);
    }

    #[test]
    fn a_refresh_before_a_width_selector_keeps_the_spacer() {
        check_repaint(
            "\x1b[?2027h\u{2764}\u{fe0f}bar",
            &[" ready\r\u{2764}"],
            "\u{fe0f}",
            "ready",
        );
        check_repaint(
            "\x1b[?2027h⌚\u{fe0e}界bar",
            &[" ready\r⌚"],
            "\u{fe0e}界",
            "ready",
        );
    }

    #[test]
    fn a_refresh_after_narrowing_keeps_the_displaced_cell() {
        let repaint =
            "\x1b[?69h\x1b[1;10s\x1b[?2027h⌚\u{fe0e}n\u{301}ow\r\n\x1b[T\x1b[2H⌚\u{fe0e}";
        let finish = "\x1b[2;2Hn\u{301}\x1b[H\x1b[2J";
        check_repaint("", &[repaint], finish, "⌚\u{fe0e}n\u{301}ow");
        check_repaint("", &[repaint, "\x1b[C"], finish, "⌚\u{fe0e}ow");
        let space = "\x1b[?69h\x1b[1;10s\x1b[?2027h⌚\u{fe0e} now\r\n\x1b[T\x1b[2H⌚\u{fe0e}";
        check_repaint("", &[space], "\x1b[H\x1b[2J", "⌚\u{fe0e} now");
    }

    #[test]
    fn scrolling_a_repaint_compares_the_whole_grapheme() {
        let limit = alacritty_terminal::term::cell::MAX_ZEROWIDTH_PER_CELL;
        let capped = format!("e{}\u{fe0f}", "\u{301}".repeat(limit));
        for mode in ["", "\x1b[?2027h"] {
            for (old, new, echo) in [
                ("e\u{301}", "e\u{301}", false),
                ("\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}", false),
                ("\u{231a}\u{fe0e}", "\u{231a}\u{fe0e}", false),
                ("\u{231a}\u{fe0e}x", "\u{231a}\u{fe0e}y", false),
                (&capped, &capped, false),
                ("e\u{301}\u{300}", "e\u{301}", false),
                ("e\u{301}", "e", false),
                ("e", "e\u{301}", false),
                ("e\u{301}", "e\u{300}", false),
                ("e\u{301}", "e\u{301}", true),
            ] {
                let (mut term, mut parser, mut history) = output_reader(40, 4);
                parser.advance(&mut term, b"alpha\r\nbravo");
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, format!("{mode}\x1b[H{old}xxxx").as_bytes());
                let input = echo.then(|| term.mark_cursor_line());
                parser.advance(&mut term, b"\x1b[2;6H");
                let (seen, _) = history.read(term.output_snapshot(), Some(seen), input);
                parser.advance(
                    &mut term,
                    format!("\x1b[H{new}xxxx\x1b[2;6H\x1b[T\r\n").as_bytes(),
                );
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                let want = if old == new && !echo {
                    vec![]
                } else {
                    vec![format!("{new}xxxx")]
                };
                assert_eq!(
                    out,
                    NewOutput::Lines(want),
                    "{mode:?} {old:?} {new:?} {echo}"
                );
            }
        }
    }

    fn check_scrolled_repaint(old: &str, repaint: &str, want: Vec<String>) {
        let (mut term, mut parser, mut history) = output_reader(5, 4);
        parser.advance(&mut term, b"aaaa\r\nbrav");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, format!("\x1b[H{old}\x1b[2;5H").as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(
            &mut term,
            format!("\x1b[H{repaint}\x1b[2;5H\x1b[T\r\n").as_bytes(),
        );
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(want), "{repaint:?}");
    }

    #[test]
    fn scrolling_a_repainted_wrap_only_reads_real_changes() {
        for (old, repaint, want) in [
            ("XXXX b", "XXXX b", vec![]),
            ("XXX界b", "XXX界b", vec![]),
            ("XXXX界", "XXXX界", vec![]),
            ("XXXXe\u{301}b", "XXXXe\u{301}b", vec![]),
            ("XXXX b", "XXXX ", vec!["XXXX".into()]),
            ("XXXX b", "XXXX \x1b[2H\x1b[1;5H b", vec!["XXXX".into()]),
            ("XXXX b", "XXXXyb", vec!["XXXXy".into()]),
        ] {
            check_scrolled_repaint(old, repaint, want);
        }
    }

    #[test]
    fn a_background_overwrite_at_the_right_edge_stays_silent() {
        for initial in ["abc def", "abc界", "\x1b[?2027habc界"] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, initial.as_bytes());
            history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[HabcX");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{initial}");
        }
    }

    #[test]
    fn widening_at_the_edge_can_restore_a_wrapped_spacer() {
        let wide = "XXXX*\u{fe0f}";
        let old = format!("\x1b[?2027h{wide}");
        check_scrolled_repaint(&old, wide, vec![]);
        check_scrolled_repaint(&format!("{old}\x1b[H{wide}"), wide, vec![]);
        check_scrolled_repaint(&old, "XXXX*", vec!["XXXX*".into()]);
    }

    #[test]
    fn narrowing_at_the_edge_can_restore_the_displaced_cell() {
        for row in ["XXX⌚\u{fe0e}b", "XX⌚\u{fe0e}界", "XX⌚\u{fe0e}界\u{301}"] {
            let old = format!("\x1b[?2027h{row}c");
            check_scrolled_repaint(&old, &format!("{row}c"), vec![]);
            check_scrolled_repaint(&old, row, vec![row.into()]);
        }
    }

    #[test]
    fn scrolling_back_across_the_reader_keeps_pending_text() {
        for (height, old, write, up, down, want) in [
            (
                4,
                "top\r\nXXXXX\r\n",
                "XXXXX\r",
                "\x1b[?69h\x1b[1;10s\x1b[2;3r\x1b[S",
                "\x1b[T\x1b[r\x1b[?69l",
                "XXXXX",
            ),
            (
                4,
                "top\r\nalpha\r\n",
                "hello\r\nworld\x1b[3H",
                "\x1b[2;4r\x1b[2S",
                "\x1b[T\x1b[r",
                "world",
            ),
            (
                4,
                "top\r\nalpha\r\nalpha\r",
                "",
                "\x1b[Lworld\r\x1b[2;4r\x1b[S",
                "\x1b[T\x1b[r",
                "world",
            ),
            (
                204,
                "\x1b[203H",
                "world\r",
                "\x1b[2;204r\x1b[201S",
                "\x1b[201T\x1b[r",
                "world",
            ),
        ] {
            let row = height - 1;
            for refresh in [None, Some(true), Some(false)] {
                let (mut term, mut parser, mut history) = output_reader(40, height);
                parser.advance(&mut term, old.as_bytes());
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, write.as_bytes());
                let (mut seen, _) = history.read(term.output_snapshot(), Some(seen), None);
                parser.advance(&mut term, up.as_bytes());
                if let Some(focused) = refresh {
                    parser.advance(&mut term, format!("\x1b[{row}H").as_bytes());
                    let (next, out) =
                        history.read(term.output_snapshot(), focused.then_some(seen), None);
                    assert_eq!(out, NewOutput::Lines(vec![]));
                    seen = next;
                }
                parser.advance(&mut term, format!("{down}\x1b[{row};6H\r\n").as_bytes());
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                let expected = if refresh == Some(false) {
                    vec![]
                } else {
                    vec![want.into()]
                };
                assert_eq!(out, NewOutput::Lines(expected), "{up:?} {refresh:?}");
            }
        }
    }

    #[test]
    fn scrolling_other_columns_keeps_an_unfinished_edit() {
        for (old, erase) in [("ok", "\x1b[2K"), ("ok\x1b[11Gstatus", "\x1b[6X")] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, format!("{old}\r\n").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{erase}result\x1b[2H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\x1b[?69h\x1b[11;20s\x1b[T\x1b[?69l\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\x1b[7G ready\r\n\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(vec!["result ready".into()]),
                "{old:?}"
            );
        }
    }

    #[test]
    fn scrolling_back_and_forth_does_not_replay_a_status_line() {
        for motion in [
            "\x1b[2H\x1b[M\x1b[L\x1b[4;9H",
            "\x1b[2;3r\x1b[S\x1b[r\x1b[4;9H\x1b[2T\r\n",
            "\x1b[?69h\x1b[6;10s\x1b[2;3r\x1b[T\x1b[?69l\x1b[r\x1b[4;9H\x1b[T\r\n",
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 5);
            parser.advance(&mut term, b"r0\r\nr1   more\r\n12345\r\nbravo123");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[3HXXXXX\x1b[4;9H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, motion.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{motion:?}");
        }
    }

    #[test]
    fn editing_between_resizes_leaves_intervening_status_lines_silent() {
        let (mut term, mut parser, mut history) = output_reader(30, 6);
        parser.advance(
            &mut term,
            b"1234567890123456789012345\r\nalpha\r\nbravo\r\ncharlie",
        );
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[3HXXXXX\x1b[4;8H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"!");
        term.resize(TermSize::new(10, 6));
        parser.advance(&mut term, b"\x1b[4Hhi");
        term.resize(TermSize::new(30, 6));
        parser.advance(&mut term, b"\x1b[4;9H\x1b[T\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
    }

    #[test]
    fn moving_spoken_rows_past_the_reader_does_not_announce_them_again() {
        for (initial, edit, width, height, finish) in [
            ("12345678\r\nbravo", "\x1b[Habcdefghx", 16, 4, "\r\n"),
            ("alpha\r\nbravo", "\x1b[HXXXXX\x1b[2;6H", 8, 4, "\x1b[T\r\n"),
            ("a\r\nb\r\nc\r\nd\r\ne\r\nf", "", 8, 6, "\x1b[4T\r\n"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, initial.as_bytes());
            history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(width, height));
            parser.advance(&mut term, finish.as_bytes());
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![]), "{initial:?}");
        }
    }

    #[test]
    fn moving_above_the_saved_rows_keeps_changes_in_the_overlap() {
        let (mut term, mut parser, mut history) = output_reader(40, OUTPUT_READ_ROWS as usize + 2);
        parser.advance(&mut term, b"old\r\nold\x1b[999B");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[2;1H\x1b[2Kresult\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\r\n\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["result".into()]));
    }

    #[test]
    fn moving_above_the_saved_rows_keeps_new_text_on_the_cursor_row() {
        for (before, edit, want) in [
            ("old", "result", "result"),
            ("old", "\x1b[2Kold", "old"),
            ("foo bar", "\x1b[3Xfoo\x1b[K ready", "foo ready"),
            ("foo bar", "\x1b[4P\x1b[4G ready", "ready"),
        ] {
            let (mut term, mut parser, mut history) =
                output_reader(40, OUTPUT_READ_ROWS as usize + 2);
            parser.advance(&mut term, format!("{before}\x1b[999B").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{edit}\r").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![want.into()]));
        }
    }

    #[test]
    fn tabbing_through_blanks_does_not_repeat_a_line() {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        parser.advance(&mut term, b"foo     bar");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\r\x1b[3C\t\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec![]));
    }

    #[test]
    fn cursor_jumps_keep_unfinished_edits_outside_the_saved_rows() {
        for (initial, edits) in [
            ("", &["\x1b[201Hresult\r\x1b[H", "\x1b[201H"][..]),
            ("", &["\x1b[205H\r\nresult\r\x1b[5H", "\x1b[205H"]),
            (
                "\x1b[5H",
                &["\x1b[205H\r\nresult\r\x1b[4H", "\x1b[5H", "\x1b[205H"],
            ),
            ("old\x1b[202H", &["\x1b[H\x1b[2Kresult\x1b[202H", "\x1b[H"]),
            ("", &["\x1b[201Hresult\r", "\x1b[H", "\x1b[201H"]),
            (
                "\x1b[203Hold\x1b[3H",
                &["\x1b[203H\x1b[2Kresult\x1b[2;205r\x1b[S\x1b[r\x1b[2K\x1b[202H"],
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 205);
            parser.advance(&mut term, initial.as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            for edit in edits {
                parser.advance(&mut term, edit.as_bytes());
                let (now, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(out, NewOutput::Lines(vec![]));
                seen = now;
            }
            parser.advance(&mut term, b"\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["result".into()]), "{edits:?}");
        }
    }

    #[test]
    fn a_background_refresh_replaces_distant_edits() {
        let (mut term, mut parser, mut history) = output_reader(40, OUTPUT_READ_ROWS as usize + 2);
        parser.advance(&mut term, b"\x1b[999B");
        history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[Hresult");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b" ready\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
    }

    #[test]
    fn a_resize_keeps_distant_edits() {
        let height = 2 * OUTPUT_READ_ROWS as usize + 2;
        for (row, old, edit, width, cursor, want) in [
            (1, "", "abcdefghijklm\r", 8, "", "abcdefghijklm"),
            (1, "123456789012", "12345678ready", 8, "\x1b[2;1H", "ready"),
            (1, "old", "result\x1b[999B", 41, "\x1b[H", "result"),
            (201, "old", "result\x1b[H", 41, "\x1b[201H", "result"),
            (202, "old", "result\x1b[999B", 41, "\x1b[202H", "result"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, height);
            parser.advance(&mut term, format!("\x1b[{row}H{old}\x1b[999B").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{row}H{edit}").as_bytes());
            term.resize(TermSize::new(width, height));
            parser.advance(&mut term, cursor.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\r\n\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert!(
                matches!(&out, NewOutput::Lines(lines) if lines.concat()==want),
                "{out:?}"
            );
        }
    }

    #[test]
    fn edits_after_a_resize_use_the_new_reader_position() {
        let height = OUTPUT_READ_ROWS as usize + 5;
        let (mut term, mut parser, mut history) = output_reader(20, height);
        parser.advance(&mut term, b"old\r\n");
        parser.advance(&mut term, &b"123456789012345\r\n".repeat(101));
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(10, height));
        parser.advance(&mut term, b"\x1b[Hresult\r");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["result".into()]));
    }

    #[test]
    fn narrowing_twice_keeps_a_replacement_above_the_reflowed_reader() {
        let (mut term, mut parser, mut history) = output_reader(40, 220);
        let line = "x".repeat(36) + "\r\n";
        parser.advance(&mut term, line.repeat(7).as_bytes());
        parser.advance(&mut term, b"old12345\r\n");
        parser.advance(&mut term, line.repeat(23).as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(8, 220));
        parser.advance(&mut term, b"\x1b[36Hresult!!\x1b[152H");
        term.resize(TermSize::new(4, 220));
        parser.advance(&mut term, b"\x1b[11H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\r\n\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["resu".into(), "lt!!".into()]));
    }

    #[test]
    fn scrolling_a_distant_line_into_the_saved_rows_does_not_repeat_it() {
        for (row, edit) in [
            (2, "\x1b[T\x1b[3;6H"),
            (2, "\x1b[T\x1b[3;1H\x1b[2L\x1b[5;6H"),
            (200, "\x1b[?69h\x1b[1;10s\x1b[T\x1b[?69l\x1b[201;6H"),
        ] {
            let (mut term, mut parser, mut history) =
                output_reader(40, OUTPUT_READ_ROWS as usize + row + 1);
            parser.advance(
                &mut term,
                format!("alpha\x1b[{row}Hbravo\x1b[999B").as_bytes(),
            );
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b" ready\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["ready".into()]));
        }
    }

    #[test]
    fn deleting_a_line_can_move_unread_text_above_the_saved_rows() {
        let (mut term, mut parser, mut history) = output_reader(40, OUTPUT_READ_ROWS as usize + 3);
        parser.advance(&mut term, b"\x1b[999B");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[3Hresult\x1b[2H\x1b[M");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["result".into()]));
    }

    #[test]
    fn moving_the_reader_up_keeps_edits_below_its_window() {
        let old = "\x1b[202Hold\x1b[4H";
        let row = "x".repeat(40);
        let wrapped = format!("\x1b[202H{}\r\nmail\x1b[4H", &row[2..]);
        let reply = format!("\x1b[202H{row}mail");
        for (before, leave, above) in [
            ("", "\x1b[5Hok\x1b[2;5r\x1b[3S\x1b[5H", vec!["ok".into()]),
            ("", "\x1b[4Hok\x1b[2;5r\x1b[2S\x1b[5H", vec!["ok".into()]),
            ("\x1b[5Hok\x1b[2;5r\x1b[3S", "\x1b[5H", vec!["ok".into()]),
            ("", "\x1b[2;5r\x1b[2S\x1b[5H", vec![]),
            ("", "\x1b[H", vec![]),
        ] {
            for (initial, edit, expected) in [
                ("\x1b[4H", "\x1b[202Hnew", vec!["new".into()]),
                (old, "\x1b[202Hnew", vec!["new".into()]),
                (&wrapped, &reply, vec!["xxmail".into()]),
                (old, "", vec![]),
            ] {
                let mut read = focused_reader(205, initial);
                let write = format!("{before}{edit}{leave}");
                assert_eq!(read(&write), NewOutput::Lines(above.clone()));
                assert_eq!(read("\x1b[204H"), NewOutput::Lines(expected), "{write:?}");
            }
        }
    }

    #[test]
    fn a_reply_wrapping_past_the_saved_rows_keeps_matching_letters() {
        let row = "x".repeat(40);
        let (old, long) = (&row[2..], format!("{row}mail"));
        // The last space wraps onto a row with no text for a reply to continue over.
        let padded = format!("{row} ");
        for (at, old, below, column, new, reply) in [
            (200, old, "mail", 1, &*row, "xx"),
            (200, old, &long, 1, &row, "xx"),
            (201, old, "mail", 1, &row, "xx"),
            (200, old, "mail", 39, "34", "34"),
            (201, old, "mail", 39, "34", "34"),
            (200, "", "mail", 1, &row, &row),
            (200, "", "mail", 39, "34", "34"),
            (200, &padded, "", 38, "34  ", "34"),
        ] {
            let initial = format!("\x1b[{at}H{old}\r\n{below}\x1b[H");
            let write = format!("\x1b[{at};{column}H{new}{below}");
            let reply = NewOutput::Lines(vec![format!("{reply}{below}")]);
            let mut read = focused_reader(205, &initial);
            assert_eq!(read(&format!("{write}\x1b[204H")), reply, "{write:?}");
            let mut read = focused_reader(205, &initial);
            read(&format!("{write}\x1b[{at};3H"));
            assert_eq!(read("\x1b[204H"), reply, "{write:?}");
        }
    }

    #[test]
    fn erasing_letters_on_both_rows_of_a_wrapped_reply_keeps_it_whole() {
        let row = "x".repeat(40);
        let mut read = focused_reader(4, "\r\nmail\x1b[H");
        let out = read(&format!("{row}mail\x1b[2;4H\x1b[X\x1b[H\x1b[X\x1b[3H"));
        assert_eq!(out, NewOutput::Lines(vec![format!("{}mai", &row[1..])]));
    }

    fn after_distant_reflow(
        width: usize,
        height: usize,
        initial: &str,
        edit: &str,
        new_width: usize,
        jump: &str,
    ) -> NewOutput {
        let (mut term, mut parser, mut history) = output_reader(width, height);
        parser.advance(&mut term, initial.as_bytes());
        parser.advance(&mut term, b"\x1b[999B");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, edit.as_bytes());
        term.resize(TermSize::new(new_width, height));
        parser.advance(&mut term, jump.as_bytes());
        let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
        parser.advance(&mut term, b"\n");
        history.read(term.output_snapshot(), Some(seen), None).1
    }

    #[test]
    fn a_reply_wraps_onto_text_added_below_since_the_last_write() {
        let row = "x".repeat(40);
        let (mut term, mut parser, mut history) = output_reader(40, 205);
        let initial = format!("\x1b[201H{}\x1b[H", &row[2..]);
        parser.advance(&mut term, initial.as_bytes());
        history.read(term.output_snapshot(), None, None);
        // The first write at the right margin is above a blank row.
        parser.advance(&mut term, b"\x1b[201;40Ha\x1b[202Hmail\x1b[201;40H\x1b[X");
        parser.advance(&mut term, b"\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let reply = format!("\x1b[201H{row}mail\x1b[204H");
        parser.advance(&mut term, reply.as_bytes());
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["xxmail".into()]));
    }

    #[test]
    fn a_reply_that_wraps_between_margins_is_read_without_the_text_beside_it() {
        let margins = "\x1b[?69h\x1b[3;6s";
        let plain = format!("\x1b[2;3Hmail\r\nX{margins}\x1b[1;3H");
        let blanked = format!("\x1b[1;3Hxabc\x1b[2;3Hmail{margins}\x1b[1;3H");
        let sides = format!("AA    BB\r\nXXmailYY\r\nPPnextQQ{margins}\x1b[1;3H");
        let bottom = format!("\x1b[2HXX\r\nXXmail{margins}\x1b[1;3r\x1b[2;3H");
        let distant = format!("\x1b[202HXXmailYY{margins}\x1b[H");
        for (height, initial, write, expected) in [
            (4, &plain, "1234mail\r\n", "1234mail"),
            (4, &sides, "1234mail\r\n", "1234mail"),
            (4, &sides, "1234make\r\n", "1234make"),
            (4, &sides, "1234mailnext\r\n", "1234mailnext"),
            (4, &sides, "1234mail\r\n\x1b[?69l", "1234mail"),
            // New text beside the margins is still read.
            (4, &sides, "\x1b[1;2HC\x1b[1;3H1234mail\r\n", "C1234mail"),
            (4, &sides, "\x1b[2HZ\x1b[1;3H1234mail\r\n", "1234\nZXmail"),
            (4, &sides, "1234mail\x1b[1;7HCC\x1b[3H", "1234CC\nmail"),
            // Replacing the last letter before the wrap splits the reply there.
            (4, &sides, "1234mail\x1b[1;6H5\x1b[3H", "1235\nmail"),
            // A reply can start right of the margins, or by blanking a letter.
            (4, &sides, "\x1b[1;37H1234mail\r\n", "1234mail"),
            (4, &blanked, " abcmake\r\n", "abcmake"),
            (4, &bottom, "1234mail\r\n\x1b[4H", "1234mail"),
            (4, &bottom, "mail1234mail\r\n\x1b[4H", "1234mail"),
            (4, &bottom, "1234mail\x1b[S\x1b[4H", "1234mail"),
            (205, &distant, "\x1b[201;3H1234mail\x1b[204H", "1234mail"),
            // A later edit beside the reply leaves it whole unless it adds text.
            (4, &sides, "1234mail\x1b[2HZ\x1b[3H", "1234\nZXmail"),
            (4, &sides, "1234mail\x1b[2H \x1b[3H", "1234mail"),
            (4, &sides, "1234mail\x1b[H\x1b[X\x1b[3H", "1234mail"),
            (4, &sides, "1234mail\x1b[2;40H \x1b[3H", "1234mail"),
            (4, &sides, "1234m\x1b[2;6Hx\x1b[3H", "1234maix"),
            (
                4,
                &sides,
                "1234mailnext\x1b[2;7HC\x1b[4H",
                "1234mailCY\nnext",
            ),
            (
                4,
                &sides,
                "1234mail\x1b[1;7H\x1b[K\x1b[?69l\x1b[3;4r\x1b[T\x1b[4H",
                "1234mail",
            ),
            // The next row can be blank.
            (5, &plain, "\x1b[3;3H1234mail\x1b[5H", "1234mail"),
        ] {
            let mut read = focused_reader(height, initial);
            let expected = expected.lines().map(str::to_owned).collect();
            assert_eq!(read(write), NewOutput::Lines(expected), "{write:?}");
        }
        let mut read = focused_reader(4, &sides);
        assert_eq!(read("1234m"), NewOutput::Lines(vec!["1234".into()]));
        assert_eq!(
            read("ail\x1b[2H\x1b[X\x1b[3H"),
            NewOutput::Lines(vec!["mail".into()])
        );
    }

    #[test]
    fn a_margin_scroll_moves_only_the_replies_between_its_margins() {
        let margins = "\x1b[?69h\x1b[3;6s";
        let sides = format!("AA    BB\r\nXXmailYY\r\nPPnextQQ{margins}\x1b[1;3H");
        let bottom = format!("\x1b[2HXX\r\nXXmail{margins}\x1b[1;3r\x1b[2;3H");
        let distant = format!("\x1b[202HXXmailYY{margins}\x1b[H");
        for (height, initial, write, expected) in [
            (4, &sides, "1234mail\x1b[1;2s\x1b[S\x1b[3H", "1234mail"),
            (4, &sides, "1234mail\x1b[7;8s\x1b[T\x1b[3H", "1234mail"),
            (
                4,
                &sides,
                "1234mail\x1b[1;3H56\x1b[1;2s\x1b[T\x1b[3H",
                "5634mail",
            ),
            (
                205,
                &distant,
                "\x1b[201;3H1234mail\x1b[1;2s\x1b[S\x1b[204H",
                "1234mail",
            ),
            (4, &sides, "1234mail\x1b[M\x1b[3H", "1234"),
            // Edits beside a reply stay on their own rows.
            (
                4,
                &bottom,
                "1234mail\x1b[2HZ\x1b[1H\x1b[S\x1b[4H",
                "1234\nZXmail",
            ),
            (
                4,
                &sides,
                "1234mailnext\x1b[1;2s\x1b[2HZQ\x1b[3;6s\x1b[S\x1b[4H",
                "mail\nZQnext",
            ),
            (
                4,
                &sides,
                "\x1b[2;3H1234next\x1b[?69l\x1b[3;7HZ\x1b[?69h\x1b[3;6s\x1b[S\x1b[4H",
                "1234next\nZQ",
            ),
        ] {
            let mut read = focused_reader(height, initial);
            let expected = expected.lines().map(str::to_owned).collect();
            assert_eq!(read(write), NewOutput::Lines(expected), "{write:?}");
        }
    }

    #[test]
    fn resizing_keeps_a_reply_that_wrapped_between_margins() {
        for (write, width, finish, expected) in [
            ("1234mail", 9, "\r\n", "mail"),
            // Narrowing splits the unread text beside the margin from the start of its row.
            ("\x1b[2;3HZ\x1b[1;4H1234mail", 2, "\r\n", "Zmail"),
            // A tab past the last column wraps without printing.
            ("1234mail\x1b[1;4H1234\t", 9, "make\r\n", "make"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, b"\x1b[2HXXXmail\x1b[?69h\x1b[4;7s\x1b[1;4H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            term.resize(TermSize::new(width, 4));
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let expected = NewOutput::Lines(vec!["1234".into(), expected.into()]);
            assert_eq!(out, expected, "{write:?}");
        }
    }

    #[test]
    fn widening_a_distant_wrapped_line_preserves_an_edit_to_its_second_row() {
        let height = OUTPUT_READ_ROWS as usize + 5;
        let out = after_distant_reflow(
            8,
            height,
            "12345678Aold",
            "\x1b[2;2Hresult\x1b[999B",
            9,
            "\x1b[2H",
        );
        assert_eq!(out, NewOutput::Lines(vec!["result".into()]));
        let unchanged =
            after_distant_reflow(8, height, "12345678Aold", "\x1b[H1", 16, "\x1b[1;13H");
        assert_eq!(unchanged, NewOutput::Lines(vec![]));
    }

    #[test]
    fn a_second_distant_edit_after_reflow_keeps_the_first() {
        let height = 2 * OUTPUT_READ_ROWS as usize + 5;
        let out = after_distant_reflow(
            40,
            height,
            "old\r\ntwo",
            "\x1b[Hresult",
            41,
            "\x1b[2Hx\x1b[H",
        );
        assert_eq!(out, NewOutput::Lines(vec!["result".into()]));
    }

    #[test]
    fn widening_a_long_wrap_keeps_edits_on_both_sides() {
        let initial = "s\r\n".repeat(150) + &"x".repeat(5000) + "\r\nstatus: ok\x1b[H";
        let clear_status = "\x1b[401;9H\x1b[K";
        for (width, first, expected) in [
            (40, "", "no"),
            (40, "y", "y\nno"),
            (21, "y", "y\nno"),
            (100, "", "no"),
            (40, "\x1b[399Hy", "y\nno"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(20, 420);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let edit = format!("{first}{clear_status}no\x1b[410H\r\n");
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(width, 420));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let lines = expected.lines().map(str::to_owned).collect();
            assert_eq!(out, NewOutput::Lines(lines), "{width} {first:?}");
        }
    }

    #[test]
    fn erasing_a_distant_wrap_breaks_the_old_line_before_a_resize() {
        let height = OUTPUT_READ_ROWS as usize + 3;
        let out = after_distant_reflow(
            8,
            height,
            "12345678abcdef",
            "\x1b[H\x1b[2Kabcdef1234\x1b[H",
            16,
            "",
        );
        assert_eq!(out, NewOutput::Lines(vec!["abcdef1234cdef".into()]));
    }

    #[test]
    fn scrolling_a_distant_row_to_the_reader_keeps_its_prefix_silent() {
        for refresh in [false, true] {
            let (mut term, mut parser, mut history) =
                output_reader(40, OUTPUT_READ_ROWS as usize + 3);
            parser.advance(&mut term, b"\x1b[2Hbravo\x1b[999B");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[201T");
            if refresh {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            }
            parser.advance(&mut term, b" ready\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["ready".into()]));
        }
    }

    #[test]
    fn distant_margin_scrolls_keep_the_edit_boundary() {
        for (text, right, row, expected) in [
            ("aaaabbbbcc\r\nxxxx", 10, 203, "NEWbcc"),
            ("foo bar baz", 7, 202, "NEW baz"),
        ] {
            let initial = format!("\x1b[202H{text}\x1b[H$ ");
            let mut read = focused_reader(row + 1, &initial);
            let scroll = format!("\x1b[?69h\x1b[5;{right}s\x1b[202;203r\x1b[T\x1b[?69l");
            let out = read(&format!("{scroll}\x1b[{row};5HNEW\r\n"));
            assert_eq!(out, NewOutput::Lines(vec![expected.into()]));
        }
    }

    #[test]
    fn margin_boundaries_do_not_displace_unread_output() {
        let rows = "abc0X\r\nabc0Y\r\n".repeat(101);
        let initial = format!("\x1b[202H{rows}ready\x1b[H");
        let mut read = focused_reader(405, &initial);
        let scroll = "\x1b[?69h\x1b[5;8s\x1b[202;403r\x1b[T\x1b[r\x1b[?69l";
        let out = read(&format!("\x1b[404;6H!{scroll}\x1b[203;5HQ\r\n"));
        assert_eq!(out, NewOutput::Lines(vec!["Q".into()]));
        assert_eq!(read("\x1b[404;7H\r\n"), NewOutput::Lines(vec!["!".into()]));
    }

    #[test]
    fn reflow_keeps_unread_edits_ahead_of_margin_boundaries() {
        let rows = "abc0X\r\nabc0Y\r\n".repeat(101);
        for (row, height, widths) in [(201, 405, &[41][..]), (404, 610, &[4, 41])] {
            let (mut term, mut parser, mut history) = output_reader(40, height);
            let initial = format!("\x1b[202H{rows}\x1b[{row}Hready\x1b[H");
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let scroll = "\x1b[?69h\x1b[5;8s\x1b[202;403r\x1b[T\x1b[r\x1b[?69l";
            parser.advance(&mut term, format!("\x1b[{row};6H!{scroll}").as_bytes());
            for &width in widths {
                term.resize(TermSize::new(width, height));
            }
            parser.advance(
                &mut term,
                format!("\x1b[{height}HX\x1b[{row};6H").as_bytes(),
            );
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["!".into()]), "{widths:?}");
        }
    }

    #[test]
    fn a_refresh_can_replace_a_margin_boundary_with_an_edit_above_the_reader() {
        let rows = "abc0X\r\nabc0Y\r\n".repeat(101);
        let initial = format!("\x1b[6Hold\x1b[213H{rows}\x1b[11H");
        let mut read = focused_reader(415, &initial);
        let jump = "\x1b[6HNEW\x1b[?69h\x1b[5;8s\x1b[213;414r\x1b[T\x1b[r\x1b[?69l\x1b[415H";
        assert_eq!(read(jump), NewOutput::Lines(vec![]));
        assert_eq!(read("\x1b[6H"), NewOutput::Lines(vec![]));
        assert_eq!(read("\r\n"), NewOutput::Lines(vec!["NEW".into()]));
    }

    #[test]
    fn rewriting_a_wide_character_split_by_a_margin_scroll_is_a_new_edit() {
        for (text, margins, expected) in [
            ("abc界\r\nxxxx", "2;4", "界"),
            ("0000X\r\nabc界", "5;8", "界"),
            ("abc界\r\nabc界tail", "2;4", "界tail"),
        ] {
            let (mut term, mut parser, mut history) =
                output_reader(40, OUTPUT_READ_ROWS as usize + 3);
            parser.advance(&mut term, format!("{text}\x1b[999B").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let edit = format!("\x1b[?69h\x1b[{margins}s\x1b[T\x1b[?69l\x1b[2;4H界\x1b[2;4H");
            parser.advance(&mut term, edit.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![expected.into()]), "{text:?}");
        }
    }

    #[test]
    fn a_prompt_redrawn_above_a_line_break_stays_silent_on_clear() {
        for (initial, edit, want) in [
            ("e\u{301}\r\nbravo\x1b[H", "e\u{301}\u{300}", vec![]),
            ("\r\n", "\x1b[H$ ", vec![]),
            ("", "one\tA\r\n\x1b[H\x1b[4G ", vec!["one     A".into()]),
            ("", "one\r\ntwo\r\n\x1b[H$  ", vec!["two".into()]),
            (
                "",
                "one\r\ntwo\r\n\x1b[H\x1b[6G ",
                vec!["one".into(), "two".into()],
            ),
            (
                "",
                "one\r\ntwo\r\n\x1b[H\x1b[6G\x1b[K",
                vec!["one".into(), "two".into()],
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\x1b[H\x1b[2J$ ");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(want));
        }
    }

    #[test]
    fn moving_below_the_saved_rows_keeps_just_the_old_prefix_silent() {
        let row = OUTPUT_READ_ROWS + 1;
        for (write, want) in [
            ("", "ready"),
            ("\rresult", "result ready"),
            ("\r \rb\x1b[6G", "bravo ready"),
            ("\x1b[2H\x1b[M\x1b[200;6H", "ready"),
            (
                "\x1b[?69h\x1b[1;12s\x1b[2H\x1b[M\x1b[?69l\x1b[200;6H",
                "ready",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, row as usize + 1);
            parser.advance(&mut term, format!("\x1b[{row}Hbravo\x1b[H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{row};6H{write}").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b" ready\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![want.into()]));
        }
    }

    #[test]
    fn overwriting_with_spaces_before_a_refresh_allows_repeated_text() {
        for (text, erase) in [("foo", "   "), ("界", "\x1b[C ")] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, format!("{text}\r").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let result = format!("{text} ready");
            parser.advance(&mut term, format!("{erase}\r{result}\r\n").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![result]));
        }
    }

    #[test]
    fn reflow_keeps_only_completed_parts_of_a_wrap_on_clear() {
        let clear = "\x1b[H\x1b[2J";
        let edit = "12345678\r\n\x1b[HA";
        let split = "ok\r\n12345678\x1b[2H\r\n\x1b[H";
        let pushed = "123456789abcd\x1b[H\r\n\x1b[H";
        let redraw = "\x1b[2H\r\n\x1b[H12345678\x1b[H\r\n";
        let clipped = "ok\r\n12345678\r\n\x1b[2H\x1b[2L\x1b[H";
        let scrolled = "12345678\r\n\x1b[3T";
        let long = "a".repeat(4 * (OUTPUT_READ_ROWS as usize + 2));
        for (initial, write, columns, tail, want) in [
            ("ABCDE\r\n\x1b[2H", "X", 8, clear, &[][..]),
            ("", split, 5, "\x1b[2J", &["ok", "1234"]),
            ("", pushed, 2, "\x1b[2J", &["12", "34"]),
            ("", redraw, 6, clear, &["1234"]),
            ("", edit, 3, clear, &["56", "78"]),
            ("", &format!("{edit}{clear}"), 5, "", &["5", "678"]),
            ("", clipped, 5, "\x1b[2J", &["ok", "1234"]),
            ("", scrolled, 2, clear, &["12", "34"]),
            (scrolled, "\x1b[4HX23", 2, clear, &[]),
            (&long, "bbbbcccc", 5, clear, &[]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            term.resize(TermSize::new(columns, 4));
            parser.advance(&mut term, tail.as_bytes());
            let (_, NewOutput::Lines(out)) = history.read(term.output_snapshot(), Some(seen), None)
            else {
                panic!()
            };
            assert_eq!(out, want, "{write:?}");
        }
    }

    #[test]
    fn widening_past_an_archived_prompt_keeps_completed_lines() {
        let prior = "x".repeat(840) + "\r\n";
        for (initial, gap, long, tail, width) in [
            ("", "L0\r\nL1\r\nL2\r\n".into(), "a".repeat(820), "", 80),
            (&prior, "\r\n".repeat(190), "a".repeat(800), "L0\r\n", 80),
            ("", "\r\n".repeat(199), "a".repeat(820), "", 80),
            ("", "a\r\n".repeat(199), "b".repeat(820), "", 820),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"wip\x1b[2J\x1b[H");
            let reply = format!("{gap}{long}\r\n{tail}");
            parser.advance(&mut term, reply.as_bytes());
            term.resize(TermSize::new(width, 4));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let lines = reply
                .lines()
                .flat_map(|line| line.as_bytes().chunks(width))
                .map(|row| String::from_utf8(row.to_vec()).unwrap())
                .collect();
            assert_eq!(out, NewOutput::Lines(lines));
        }
    }

    #[test]
    fn consecutive_resizes_bound_the_saved_fragments_of_a_replacement() {
        let long = format!("\x1b[H{}b", "a".repeat(8000));
        let completed = format!("{long}\x1bD\x1b[A");
        let short = format!("\x1b[H{}b\x1b[B\x1b[A", "a".repeat(404));
        let suffix = "z".repeat(799);
        let wide = format!("\x1b[H{}{suffix}", "a界b".repeat(400));
        let wide_start = format!("\x1b[3H{suffix}");
        for (width, height, initial, replacement, batches, expected) in [
            (400, 21, "\x1b[21Hb", &long, &[&[402, 2][..]][..], "!"),
            (800, 3, &wide_start, &wide, &[&[802, 2]], "!"),
            (404, 3, "\x1b[2Hb", &short, &[&[406, 2, 404]], "!"),
            (404, 3, "\x1b[2Hb", &short, &[&[406], &[2, 404]], "!"),
            (404, 3, "\x1b[2Hc", &short, &[&[406], &[2, 404]], "b!"),
            (400, 21, "\x1b[21Hb", &long, &[&[402, 2, 400]], "!"),
            (400, 21, "\x1b[21Hb", &long, &[&[402, 2, 3]], "!"),
            (400, 21, "\x1b[21Hb", &completed, &[&[402, 2, 400]], "!"),
            (400, 21, "\x1b[21Hb", &completed, &[&[402, 2, 3]], "!"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, height);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, replacement.as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for &widths in batches {
                for &columns in widths {
                    term.resize(TermSize::new(columns, height));
                }
                let (now, output) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(output, NewOutput::Lines(vec![]));
                seen = now;
            }
            parser.advance(&mut term, b"!\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![expected.into()]));
            let blank = cell_hash(&Cell::default());
            term.output_snapshot()
                .read(true, blank, previous_row, |_, saved| {
                    assert!(saved.above.capacity() <= 2 * OUTPUT_READ_ROWS as usize);
                });
        }
    }

    #[test]
    fn widening_keeps_a_rewrite_of_an_unread_wrap_whole() {
        for (width, initial, steps) in [
            (2, "foo\x1b[H", &[(8, false)][..]),
            (2, "foo\x1b[1;2H", &[(8, true)]),
            (8, "foo\r", &[(2, true), (8, false)]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            for &(columns, refresh) in steps {
                term.resize(TermSize::new(columns, 4));
                if refresh {
                    let (next, out) = history.read(term.output_snapshot(), Some(seen), None);
                    assert_eq!(out, NewOutput::Lines(vec![]));
                    seen = next;
                }
            }
            parser.advance(&mut term, b"\rfoz\rfoo\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["foo".into()]), "{initial:?}");
        }
    }

    #[test]
    fn widening_keeps_rewrites_whole_across_the_reader_window() {
        for (initial, pauses, finish) in [
            ("\r\nfoo\x1b[H", &[][..], "\x1b[2Hfoz\rfoo\r\n"),
            ("hi\r\nfoo\x1b[H", &[], "\x1b[2Hfoz\rfoo\r\n"),
            ("hi\r\nfoo\x1b[H", &[], "\x1b[2;3Hz\rfoo\r\n"),
            ("hi\r\nfoo\x1b[H", &["\x1b[2;3Hz\rfo"], "o\r\n"),
            ("foo\r\n", &["", "\x1b[H"], "foz\rfoo\r\n"),
            ("foo", &["\r"], "foz\rfoo\r\n"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(2, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(8, 4));
            for pause in pauses {
                parser.advance(&mut term, pause.as_bytes());
                let (next, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(out, NewOutput::Lines(vec![]));
                seen = next;
            }
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["foo".into()]), "{initial:?}");
        }
    }

    #[test]
    fn reprinting_the_first_cell_does_not_commit_a_temporary_width() {
        for text in ["z", "界", "e\u{301}"] {
            let (mut term, mut parser, mut history) = output_reader(1001, 501);
            parser.advance(&mut term, format!("\x1b[2H{text}\x1b[H").as_bytes());
            parser.advance(&mut term, &[b'a'; 1000]);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(2, 501));
            parser.advance(&mut term, format!("\x1b[501H{text}").as_bytes());
            term.resize(TermSize::new(1001, 501));
            parser.advance(&mut term, b"\x1b[1;1001H\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{text}");
        }
    }

    #[test]
    fn cutting_a_wrap_during_resize_forgets_only_the_discarded_suffix() {
        let line = "a".repeat(1000);
        for (initial, rows, write, expected) in [
            (
                format!("\x1b[2Hxyz\x1b[H{line}"),
                501,
                "\r\n\x1b[2;3Hz\r\n",
                "z",
            ),
            (format!("{line}\x1b[H"), 400, "\x1b[1;801Ha\r\n", "a"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(1001, 503);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            for (columns, height) in [(2, 503), (2, rows), (1001, rows)] {
                term.resize(TermSize::new(columns, height));
            }
            parser.advance(&mut term, write.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![expected.into()]), "{rows}");
        }
    }

    #[test]
    fn cutting_a_wrap_above_the_reader_forgets_the_discarded_suffix() {
        for letter in ["z", "a"] {
            let (mut term, mut parser, mut history) = output_reader(10, 600);
            parser.advance(&mut term, format!("{}\x1b[51H", "a".repeat(600)).as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[H");
            for (columns, rows) in [(2, 600), (2, 210), (500, 210)] {
                term.resize(TermSize::new(columns, rows));
            }
            parser.advance(&mut term, format!("\x1b[1;421H{letter}\r\n").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![letter.into()]));
        }
    }

    #[test]
    fn cutting_a_joined_replacement_forgets_its_discarded_suffix() {
        for letter in ["z", "a"] {
            let (mut term, mut parser, mut history) = output_reader(4, 503);
            let line = "b".repeat(212) + &"a".repeat(788) + "\x1b[54H";
            parser.advance(&mut term, line.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(1001, 503));
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for (columns, rows) in [(2, 503), (2, 400), (1001, 400)] {
                term.resize(TermSize::new(columns, rows));
            }
            parser.advance(&mut term, format!("\x1b[1;801H{letter}\r\n").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![letter.into()]));
        }
    }

    #[test]
    fn cutting_a_wrap_counts_the_replacement_above_the_reader() {
        let (mut term, mut parser, mut history) = output_reader(390, 600);
        parser.advance(
            &mut term,
            format!("old\r\n{}\x1b[2H", "a".repeat(590)).as_bytes(),
        );
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(
            &mut term,
            format!("\x1b[H{}a\r", "x".repeat(390)).as_bytes(),
        );
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        for (columns, rows) in [(2, 600), (2, 410), (390, 410)] {
            term.resize(TermSize::new(columns, rows));
        }
        parser.advance(&mut term, b"\x1b[3;41Ha\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["a".into()]));
    }

    #[test]
    fn cutting_an_evicted_replacement_keeps_the_visible_prefix_silent() {
        let (mut term, mut parser, mut history) = output_reader(390, 400);
        term.grid_mut().update_history(0);
        let text = format!("{}\r\n{}\x1b[2H", "b".repeat(390), "a".repeat(590));
        parser.advance(&mut term, text.as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(
            &mut term,
            format!("\x1b[H{}a\r", "x".repeat(390)).as_bytes(),
        );
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        term.resize(TermSize::new(2, 400));
        term.resize(TermSize::new(2, 305));
        parser.advance(&mut term, b"\x1b[305H");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
    }

    #[test]
    fn resizing_after_a_wide_spacer_disappears_keeps_the_suffix_silent() {
        for (width, text, narrow, repaint, wide) in [
            (8, "界OK", 1, "", 8),
            (8, "1234567界OK", 8, "\r界OK", 16),
            (16, "1234567界OK", 8, "\r界OK", 16),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 4);
            parser.advance(&mut term, text.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(narrow, 4));
            parser.advance(&mut term, repaint.as_bytes());
            term.resize(TermSize::new(wide, 4));
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{width} {text}");
        }
    }

    #[test]
    fn erasing_a_wide_glyph_keeps_its_suffix_silent_at_one_column() {
        for (initial, write, widths) in [
            ("界OK", " ", &[][..]),
            ("界OK", "\r \r", &[1, 8]),
            ("A界OK", "世\r  ", &[]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, format!("{initial}\x1b[H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            for &width in widths {
                term.resize(TermSize::new(width, 4));
            }
            parser.advance(&mut term, b"\r\n");
            term.resize(TermSize::new(1, 4));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{widths:?}");
        }
    }

    #[test]
    fn reprinting_a_wide_glyph_in_a_clipped_replacement_stays_silent() {
        let (mut term, mut parser, mut history) = output_reader(16, 210);
        parser.advance(&mut term, "old\r\n界OK\x1b[2H".as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, "\x1b[H123456789012345界\r".as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        term.resize(TermSize::new(8, 210));
        parser.advance(&mut term, "\r界OK".as_bytes());
        term.resize(TermSize::new(20, 210));
        parser.advance(&mut term, b"\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
    }

    #[test]
    fn reprinting_a_distant_wide_glyph_keeps_only_the_edit() {
        for (edit, repaint, expected) in [
            ("\x1b[204;12HX\x1b[H", "\x1b[205H界OK", vec!["X".into()]),
            ("", "\x1b[204;8H界OK", vec![]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(16, 206);
            parser.advance(&mut term, "\x1b[204H1234567界OK\x1b[H".as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(8, 206));
            parser.advance(&mut term, repaint.as_bytes());
            term.resize(TermSize::new(16, 206));
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(expected), "{repaint:?}");
        }
    }

    #[test]
    fn short_replies_keep_their_end_through_repaints_and_reflow() {
        let mail = "12xx\r\nmail\x1b[H";
        let partial = "12\r\nmail\x1b[H";
        let above = "1234mail\x1b[A\x1b[2GX\x1b[B\r\n";
        let tab = "123456789012ma \x08\til\r\n";
        let tab_above = "        abcdmail\x1b[A\r\t\x1b[B\r\n";
        let wider = "12345678mail\r\n";
        let insert = "\x1b[L\x1b[2;3Hcdmail\r\n";
        let delete = "\x1b[B\x1b[M\x1b[1;3Hcdmail\r\n";
        let repaint = "\x1b[Xabcdefghij\r\t\r\n";
        let wrap = "\x1b[1;6Hai\r\n";
        let skip = "\x1b[2;6Ha\r\n";
        let filled = "\x1b[3;4H\x1b[88;1;1;1;4$xma";
        let later = "\x1b[1;5Ha\r\n";
        let scattered = "mail\r\n\r\n\r\n\r\nmail\x1b[4H";
        let moved = "\x1b[5H123456m\x1b[2H\x1b[2M";
        let full = "1234\r\nma\x1b[H";
        let ma = "\r\nma\x1b[H";
        let bottom = "\x1b[2;4r\x1b[4H";
        let blanked = "\x1b[2H \rm\x1b[H";
        let scrolled = "\x1b[2;5r\x1b[5Hok\r\n\r\n\r\n";
        let wrapped = "\x1b[2;4r\x1b[4Hab\x1b[S  cdef\x1b[5H\r\n";
        let shifted = "\x1b[2;5r\x1b[2Hok\x1b[T\x1b[5H\r\n";
        let parted = "1234m\x1b[1;2r\x1b[T\x1b[3;2Ha\r\n";
        let boxed = "1234567890\x1b[88;2;3;2;4$x\r\n";
        let slid = "\x1b[2;5r\x1b[3H123456m\x1b[S\x1b[3;2Ha\x1b[3;5Hz\r\n";
        let deleted = "\x1b[5Hok\x1b[2H\x1b[3M\x1b[5H";
        let raised = "\x1b[2;5r\x1b[5Hok\x1b[3S";
        let renewed = "\x1b[5H\x1b[1J\x1b[4Hnew\x1b[2H\x1b[M\x1b[5H";
        let cleared = "\x1b[5H\x1b[1J\x1b[2H\x1b[M\x1b[5H";
        let tail = "Y\x1b[88;1;4;1;4$x\r\n";
        let edited = "\x1b[2;2HY\x1b[88;2;4;2;4$x";
        let reply = "\x1b[5Hma  z\x1b[4H";
        let lifted = "\x1b[2;5r\x1b[4H\x1b[2K123456m\x1b[2S\x1b[3;2Ha";
        let lies = "\x1b[5HLies\x1b[4H";
        let retyped = "\x1b[2;5r\x1b[5H \rNie\x1b[3S\x1b[2;4H";
        let refilled = "\x1b[3H123456m\x1b[5H\r\n";
        let followed = "\x1b[2;5r\x1b[5Hx\x1b[3S\x1b[2H123456m\x1b[5H";
        for (width, initial, write, after, finish, expected) in [
            (4, "abcd ", "\x1b[1;1;1;1$z\x1b[1;4;1;4$z\r\n", 2, "", ""),
            (4, "abcd123", "\x1b[1;4;1;4$z\r123\r\n", 4, "", ""),
            (4, "abcd123", "\x1b[1;1;1;4$z\r123\r\n", 4, "", ""),
            (4, "1234界OK\x1b[H", "\r\nA\r\n", 4, "", "A"),
            (8, "界OK\x1b[H", "A\r\n", 1, "", "A"),
            (80, "界OK", "\rA\r\n", 80, "", "A"),
            (8, "A界OK", "\r世\r\n", 8, "", "世"),
            (8, "xA界OK", "\rq世\r\n", 8, "", "q世"),
            (8, "xA界OK", "\rx世\r\n", 2, "", "x世"),
            (8, "xA界OK", "\rq世\r\n", 1, "", "q"),
            (8, "x界OK", "\rqA\r\n", 8, "", "qA"),
            (8, "abc界OK", "\r世pQ\r\n", 8, "", "世pQ"),
            (8, "abc界OK", "\r世pQ\r\n", 1, "", "pQ"),
            (8, "abc界OK", "\rabcZ\r\n", 8, "", "abcZ"),
            (8, "abc界OK", "\rabc  \r\n", 8, "", ""),
            (8, "abc界\x1b[H", "abc  Z\r\n", 8, "", "abc  Z"),
            (4, "1234A界", "\rA  Z\r\n", 8, "", "A  Z"),
            (8, "abc界", "\rabc  \r\n", 2, "", ""),
            (8, "abc界", "\rabc  ", 2, "\r\n", ""),
            (4, "a界世\x1b[H", "a  世\r\n", 4, "", ""),
            (5, "a界OK", "\ra 世\r\n", 3, "", "a 世"),
            (4, "1234A界", "\rA Z\r\n", 3, "", "A Z"),
            (8, "a世界OK", "\ra世 ", 2, "Z\r\n", "a世 Z"),
            (8, "abc界OK", "\rabc ", 3, "Z\r\n", "abc Z"),
            (8, "Lies\x1b[H", " \r", 80, "Nie\r\n", "Nie"),
            (8, "abc界OK", "\rabc Z\r\n", 8, "", "abc Z"),
            (8, "abc界OK", "\ra\x1b[4GZ\r\n", 8, "", "abcZ OK"),
            (8, "A界OK\x1b[H", " \r世\r\n", 8, "", "世"),
            (8, "12345678A界OK\x1b[2;1H", "世\r\n", 8, "", "世"),
            (4, "123界OK\x1b[H", " \rabc界\r\n", 4, "", "abc界"),
            (4, "123界OK\x1b[H", " \rabc界\r\n", 8, "", "abc界"),
            (4, "123fg\x1b[H", " \rabc界\r\n", 4, "", "abc界"),
            (2, "a\r\n界x\x1b[H", " \rzz界\r\n", 2, "", "zz界"),
            (3, "12界\x1b[H", " \rab界世\r\n", 2, "", "ab界世"),
            (4, "1234Lies!\x1b[H", "\r\nNiesabc\r\n", 4, "", "Nies\nabc"),
            (4, "123界78\x1b[H", " \rabcde\r\n", 4, "", "abcde"),
            (4, "old\r\nma\x1b[H", "1234mail\r\n", 4, "", "1234mail"),
            (4, "a", "\r\x1b[Xxx\r\x1b[X\rabcde\r\n", 4, "", "abcde"),
            (4, "12\r\nma\x1b[H", "1234mail\r\n", 4, "", "34mail"),
            (4, "12\r\nmail\x1b[H", "1234mail\r\n", 4, "", "34mail"),
            (2, "ab12\x1b[2;1H", "", 4, "34\r\n", "34"),
            (2, "ab12\r\nmail\x1b[2;1H", "", 4, "34mail\r\n", "34mail"),
            (2, "hi\r\n1234\x1b[H", "", 4, "\x1b[2;3H56\r\n", "56"),
            (
                2,
                "hi\r\n1234\r\nmail\x1b[H",
                "",
                4,
                "\x1b[2;3H56mail\r\n",
                "56mail",
            ),
            (4, "\r\nma\x1b[H", "1234mai\x08ke\r\n", 4, "", "1234make"),
            (4, "\r\nma\x1b[H", "1234ma\x08 \x08\r\n", 4, "", "1234m"),
            (
                4,
                "12\r\nmail\x1b[H",
                "1234mail\x1b[A\x1b[B\r\n",
                4,
                "",
                "34mail",
            ),
            (4, partial, above, 4, "", "1X34mail"),
            (4, partial, "1234mail\x1b[A", 8, "\r\n", "34mail"),
            (4, "ab\r\nma\x1b[H", "1234ma\x1b[Ad", 8, "\r\n", "12d4ma"),
            (12, "\r\nmail\x1b[H", tab_above, 12, "", "abcdmail"),
            (4, "\r\nmail\x1b[H", "1234mail\x08", 8, "\r\n", "1234mail"),
            (4, "12\r\nm界\x1b[H", "1234m", 8, "X\r\n", "34mX"),
            (
                6,
                "界ilxy\x1b[H",
                "  il\x08\x08\x08",
                3,
                "\x1b[2HZ\r\n",
                "iZ",
            ),
            (4, "ab界x\x1b[H", "\x1b[4Gab\r\n", 4, "", "ab"),
            (4, "ab界x\x1b[H", "\x1b[3G ", 8, "\r\n", ""),
            (4, "abc界x\x1b[H", "\x1b[3G ", 8, "\r\n", ""),
            (4, "abc界x\x1b[H", "\x1b[3G \x1b[3GZ", 8, "\r\n", "Z"),
            (12, "\r\nma\x1b[H", tab, 12, "", "123456789012ma\t     il"),
            (4, mail, "12\x1b[K34mail\r\n", 4, "", "34mail"),
            (4, mail, "12  \x1b[3G34mail\r\n", 4, "", "34mail"),
            (4, mail, "\x1b[2K1234mail\r\n", 4, "", "1234mail"),
            (4, "12\r\nmail\x1b[H", "", 8, wider, "345678mail"),
            (4, "\r\nmail\x1b[H", "", 8, wider, "12345678mail"),
            (4, "ab\r\nmail\x1b[H", insert, 4, "", "cdmail"),
            (4, "ab\r\n\r\nmail\x1b[H", delete, 4, "", "cdmail"),
            (4, "12\r\nmail\x1b[H", "1234fa", 8, "\r\n", "34fa"),
            (4, "12\r\nmail\x1b[H", "1234ma\x1b[K\r\n", 4, "", "34ma"),
            (4, "Lo d\r\nin\x1b[H", "Loading\r\n", 4, "", "Loading"),
            (4, "ab\r\nma\x1b[1;3H", "cdmail\r\n", 4, "", "cdmail"),
            (4, "ab  \r\nmail\x1b[1;3H", "cdmail\r\n", 4, "", "cdmail"),
            (4, "12\r\nmail\x1b[H", "12  mail\r\n", 4, "", ""),
            (4, "abcdmail\x1b[1;3H", "cdmail\r\n", 4, "", ""),
            (12, "\r\nma\x1b[H", "\tbcdemail\r\n", 12, "", "bcdemail"),
            (12, "abcdefghijkl\r", repaint, 12, "", "abcdefghij"),
            (12, "abcd12345678\r", "\x1b[XA\t\r\n", 12, "", "A"),
            (
                12,
                "\r\nma\x1b[H",
                "a\tbcdemail\r\n",
                12,
                "",
                "a\t      bcdemail",
            ),
            (4, "old\r\nmail\x1b[H", "1234ma\x1b[K\r\n", 4, "", "1234ma"),
            (4, "aqqq\r\nmail\x1b[H", "a bxma\x1b[K\r\n", 4, "", "a bxma"),
            (4, "1234\r\nmail\x1b[H", "1234ma\x1b[K\r\n", 4, "", ""),
            (4, "\r\nmail\x1b[H", "1234ma\x1b[K\r\n", 4, "", "1234ma"),
            (4, "\r\nmail\x1b[H", "1234ma  \r\n", 4, "", "1234ma"),
            (4, "\r\nmail\x1b[H", "1234m il\r\n", 4, "", "1234m il"),
            (4, "\r\nmail\x1b[H", "1234ma o\r\n", 4, "", "1234ma o"),
            (4, "a界xhi\x1b[H", "a  xh\x1b[KZ\r\n", 4, "", "a  xhZ"),
            (4, "ab\r\nmail\x1b[H", " \r1234ma\r\n", 4, "", "1234ma"),
            (4, "a\r\nmail\x1b[H", " \r1234fa\r\n", 4, "", "1234fa"),
            (80, "Lies\r", " \rNie", 1, "s\r\n", "Nies"),
            (80, "Lies\r", " \rNi", 2, "e\r\n", "Nie"),
            (80, "Lies\r", " \rNie\r\n", 2, "", "Nie"),
            (80, "LiesMore\r", " \rNiesM", 2, "o\r\n", "NiesMo"),
            (4, "LiesMore\x1b[H", " \rNiesMo\r\n", 4, "", "NiesMo"),
            (4, "LiesMore\x1b[H", " \rNiesMo\r\n", 8, "", "NiesMo"),
            (80, "Lies\r", " \rTies\rT\r\n", 80, "", "Ties"),
            (80, "Lies", "\r \rNi\r\n", 81, "", "Ni"),
            (80, "Lies", "\r \rNi\r\n", 1, "", "Ni"),
            (80, "Lies", "\r \rNi", 81, "\r\n", "Ni"),
            (80, "Lies", "\r \rNi", 81, "e\r\n", "Nie"),
            (3, "mail\x1b[H", "mama\x1b[S", 6, wrap, "mama ai"),
            (6, "\r\nma\x1b[H", "123456m", 6, skip, "123456ma   a"),
            (4, "abcd1234\r\nmail\x1b[H", filled, 8, later, "XXXXa234"),
            (6, scattered, moved, 3, "\x1b[4;3Ha\r\n", "123456m a"),
            (4, full, " \r1234m\x1b[H\x1b[L\x1b[4H", 4, "", "1234m"),
            (4, ma, "1234m\x1b[H\x1b[L\x1b[3;2Ha\r\n", 4, "", "1234ma"),
            (4, "\r\n\r\nma\x1b[2H", parted, 4, "", "ma"),
            (4, bottom, "123456ma\r\n", 4, "", "123456ma"),
            (4, "\x1b[4H", scrolled, 4, "", "ok"),
            (4, "\x1b[3H", wrapped, 4, "", "ab\ncdef"),
            (4, "\x1b[3H", shifted, 4, "", "ok"),
            (6, ma, "123456m\x1b[2;5Ha\r\n", 6, "", "123456ma  a"),
            (6, ma, "123456m\x1b[2;3Ha\r\n", 6, "", "123456maa"),
            (4, "\r\nmail\x1b[H", blanked, 8, "\x1b[2Hma\r\n", "ma"),
            (4, "\r\nwxyzabcd\x1b[H", boxed, 4, "", "123456XX\n90"),
            (6, "\x1b[3H\r\nma  z\x1b[3H", slid, 6, "", "123456ma"),
            (10, "\x1b[4H", deleted, 10, "", "ok"),
            (10, "\x1b[4H", raised, 10, "", "ok"),
            (10, "\x1b[4Hold", renewed, 10, "", "new"),
            (10, "\x1b[4Hold", cleared, 10, "", ""),
            (2, "ab1234\r\n\x1b[2H", "", 4, tail, "YX"),
            (4, "ab12cd3456\r\n\x1b[2H", edited, 8, "\r\n", "cY3X"),
            (6, reply, lifted, 8, "\r\n\x1b[5H", "123456ma"),
            (8, lies, retyped, 8, "\r\n\x1b[5H", "Nie"),
            (8, lies, retyped, 12, "\r\n\x1b[5H", "Nie"),
            (6, "\x1b[4H", "\x1b[3;5r\x1b[2S", 5, refilled, "123456m"),
            (6, "\x1b[4H", followed, 6, "", "123456m"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 5);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            if width != after {
                term.resize(TermSize::new(after, 5));
            }
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(expected.lines().map(str::to_owned).collect()),
                "{write:?} {after} {finish:?}"
            );
        }
    }

    #[test]
    fn resizing_after_many_edits_keeps_the_end_of_a_wrapped_reply() {
        for finish in ["a\x1b[Cz\r\n", "a\x1b[H\r\n\x1b[40H"] {
            let (mut term, mut parser, mut history) = output_reader(40, 40);
            parser.advance(&mut term, b"\x1b[27Hma z\r\nend\x1b[26H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            // Narrowing the edits above the reply fills the list of distant rows.
            let line = "1234567890".repeat(4);
            let write = format!("\x1b[H{}\x1b[26H{line}m", line.repeat(25));
            parser.advance(&mut term, write.as_bytes());
            term.resize(TermSize::new(5, 40));
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![line + "ma"]), "{finish:?}");
        }
    }

    #[test]
    fn a_refresh_after_blanking_a_wide_character_keeps_only_real_replies() {
        for (finish, expected) in [("\r\n", vec![]), ("Z\r\n", vec!["OK  Z".into()])] {
            let (mut term, mut parser, mut history) = output_reader(16, 4);
            parser.advance(&mut term, "status: OK界".as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\rstatus: OK  ");
            term.resize(TermSize::new(8, 4));
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(expected));
        }
    }

    #[test]
    fn erasing_a_distant_continuation_starts_a_separate_reply() {
        let (mut term, mut parser, mut history) = output_reader(4, 205);
        parser.advance(&mut term, b"\x1b[203;1H12\r\nmail\x1b[203;1H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"1234x");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\x1b[203;1HAB\x1b[204;1H\x1b[2KZZ\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["AB34".into(), "ZZ".into()]));
    }

    #[test]
    fn a_refresh_keeps_the_start_of_an_edited_continuation() {
        let mail = "\r\nmail\x1b[H";
        let partial = "12\r\nmail\x1b[H";
        let wide = "a界xhi\x1b[H";
        let ma = "\r\nma\x1b[H";
        for (initial, first, before, last, after) in [
            ("mail\x1b[H", " \rma\x1b[C", "", "\r\n", "ma"),
            ("mail\x1b[H", " \rma\x1b[C", "", "l\r\n", "mail"),
            (ma, "1234m\x1b[H", "", "\x1b[2;2Ha\r\n", "1234ma"),
            (ma, "1234m\x1b[H", "", "\x1b[L\x1b[3;2Ha\r\n", "1234ma"),
            ("12\r\nmail\x1b[H", "1234m", "34", "a\x1b[K\r\n", "ma"),
            (ma, "1234mai\x08", "1234", "ke\r\n", "make"),
            (ma, "1234ma\x08 ", "1234", "\x08\r\n", "m"),
            (partial, "1234mail\x1b[A", "", "\x1b[B\r\n", "34mail"),
            (mail, "1234m\x1b[3G", "1234", "\r\n", "m"),
            ("abcdcdefx\x1b[H", "1234ma", "1234", " \r\n", "ma"),
            (
                "12\r\nmail\x1b[H",
                "1234mail\x1b[A\r\n",
                "34",
                "\r\n",
                "mail",
            ),
            (
                "old\r\nmail\x1b[H",
                "\x1b[2K1234m",
                "1234",
                "a\x1b[K\r\n",
                "ma",
            ),
            ("\r\nmailXXXX\x1b[H", "1234m", "1234", "\r\n", "m"),
            ("\r\nmailXXXX\x1b[H", "1234m", "1234", "\x1b[X\r\n", "m il"),
            ("\r\nmailXXXX\x1b[H", "1234m", "1234", "\x1b[Xo\r\n", "moil"),
            (mail, "1234m", "1234", "a\x1b[K\r\n", "ma"),
            (
                "1234mailMORE\x1b[H",
                "ab12ma",
                "ab12",
                "\x1b[3G \x1b[G\x1b[XZ\r\n",
                "Za l",
            ),
            (mail, "1234m", "1234", "a  \r\n", "ma"),
            (mail, "1234m", "1234", " il\r\n", "m il"),
            (mail, "1234m", "1234", "a o\r\n", "ma o"),
            (mail, "1234ma\x1b[K", "1234", "\r\n", "ma"),
            (mail, "1234ma  ", "1234", "\r\n", "ma"),
            (mail, "1234m il", "1234", "\r\n", "m il"),
            (mail, "1234ma o", "1234", "\r\n", "ma o"),
            (mail, "1234ma", "1234", "\x1b[P\x1b[2GZ\r\n", "mZ"),
            (mail, "1234  ", "1234", "  \r\n", ""),
            (wide, "a  xh\x1b[K", "", "Z\r\n", "hZ"),
            (wide, "a  xh\x1b[K", "", "\r\n", ""),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            for (write, expected) in [(first, before), (last, after)] {
                parser.advance(&mut term, write.as_bytes());
                let (next, out) = history.read(term.output_snapshot(), Some(seen), None);
                seen = next;
                assert_eq!(
                    out,
                    NewOutput::Lines(expected.lines().map(str::to_owned).collect()),
                    "{first:?} {last:?}"
                );
            }
        }
    }

    #[test]
    fn moving_or_resizing_after_a_refresh_keeps_only_the_typed_continuation() {
        let ma = "\r\nma\x1b[H";
        let mail = "\r\nmail\x1b[H";
        let wide = "ab界cd界x\x1b[H";
        let above = "abcd1234\r\nmail\x1b[2;1H";
        let joined = "1234mail\x1b[H";
        let fill = "\x1b[88;1;1;1;4$x";
        let typed = "1\x1b[88;1;1;1;4$x";
        let retyped = "\x1b[88;1;1;1;4$x\rab";
        let narrow = "\x1b[3;2Ha\r\n";
        let later = "\x1b[1;6Ha\r\n";
        for (width, initial, write, read, then, widths, finish, expected) in [
            (4, mail, "1234mai\x08", "1234", "", &[8][..], "\r\n", "mai"),
            (4, mail, "1234m", "1234", "\x1b[2C", &[8], "\r\n", "m"),
            (4, mail, "1234m", "1234", "\x1b[2C", &[8], later, "ma"),
            (4, "\r\n1a\x1b[H", "abcd1", "abcd", "", &[8], "X\r\n", "1X"),
            (4, wide, "1234ma", "1234", "", &[12, 4], " \r\n", "ma"),
            (4, mail, "1234m", "1234", "a\x1b[C", &[], "\r\n", "ma"),
            (4, mail, "1234m", "1234", "a\x1b[A", &[], "\x1b[B\r\n", "ma"),
            (4, mail, "1234m", "1234", "a\x1b[A", &[8], "\r\n", "ma"),
            (4, above, "5678mX", "5678", "\x1b[A", &[12], "\r\n", "mX"),
            (6, ma, "123456m\x1b[2C", "123456", "", &[3], narrow, "ma"),
            (4, joined, fill, "", "", &[8], later, "XXXX"),
            (4, joined, fill, "", "", &[8], "\x1b[1;5Hm\r\n", "XXXX"),
            (4, joined, typed, "", "", &[9], "\x1b[1;9H\r\n", "XXXX"),
            (4, joined, retyped, "", "", &[9], "\r\n", "abXX"),
        ] {
            for refresh in [false, true] {
                let (mut term, mut parser, mut history) = output_reader(width, 4);
                parser.advance(&mut term, initial.as_bytes());
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, write.as_bytes());
                let (mut seen, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(
                    out,
                    NewOutput::Lines(read.lines().map(str::to_owned).collect())
                );
                parser.advance(&mut term, then.as_bytes());
                if refresh {
                    (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
                }
                for &width in widths {
                    term.resize(TermSize::new(width, 4));
                }
                parser.advance(&mut term, finish.as_bytes());
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(
                    out,
                    NewOutput::Lines(vec![expected.into()]),
                    "{write:?} {then:?} {finish:?} {refresh}"
                );
            }
        }
    }

    #[test]
    fn a_wrapped_reply_keeps_matching_letters_on_the_next_row() {
        let mail = "x".repeat(80) + "\r\nmail";
        for (width, height, initial, write, after, rest, last, expected) in [
            (80, 5, mail.as_str(), "\r \rfa", 79, "il", 79, "fail"),
            (1, 5, "Lies\x1b[H", " \rN", 1, "ies", 1, "Nies"),
            (80, 4, "Lies\r", " \rNi", 2, "e", 80, "Nie"),
        ] {
            for refresh in [false, true] {
                let (mut term, mut parser, mut history) = output_reader(width, height);
                parser.advance(&mut term, initial.as_bytes());
                let (mut seen, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, write.as_bytes());
                if refresh {
                    let (now, out) = history.read(term.output_snapshot(), Some(seen), None);
                    assert_eq!(out, NewOutput::Lines(vec![]));
                    seen = now;
                }
                term.resize(TermSize::new(after, height));
                parser.advance(&mut term, rest.as_bytes());
                term.resize(TermSize::new(last, height));
                parser.advance(&mut term, b"\r\n");
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(
                    out,
                    NewOutput::Lines(vec![expected.into()]),
                    "{write:?} {refresh}"
                );
            }
        }
    }

    #[test]
    fn a_short_reply_on_a_continuation_stops_at_the_last_typed_character() {
        let (mut term, mut parser, mut history) = output_reader(4, 4);
        parser.advance(&mut term, b"1234Lies\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\r\nNi\r");
        let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
        parser.advance(&mut term, b"\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["Ni".into()]));
    }

    #[test]
    fn narrowing_a_wide_replacement_to_one_column_keeps_the_reply() {
        for (count, widths, reply, expected) in [
            (150, &[1][..], "\x1b[156HNEW\r\n", "NEW"),
            (196, &[2, 1], "\x1b[202HNEW\r\n", "NEW"),
            (150, &[1, 2], "\r\nN\r\n", "N"),
            (201, &[3, 1, 2], "\r\nN\r\n", "N"),
            (150, &[1, 300], "\x1b[2HNEW\r\n", "NEW"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(count * 2, 600);
            parser.advance(&mut term, b"old\r\nhello\r");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(
                &mut term,
                format!("\x1b[H{}h\r", "界".repeat(count)).as_bytes(),
            );
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for &width in widths {
                term.resize(TermSize::new(width, 600));
            }
            parser.advance(&mut term, reply.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![expected.into()]), "{widths:?}");
        }
    }

    #[test]
    fn one_column_replies_keep_spaces_and_hard_breaks() {
        let (mut term, mut parser, mut history) = output_reader(1, 20);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"one two\r\nthree\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(
            out,
            NewOutput::Lines(vec!["one two".into(), "three".into()])
        );
    }

    #[test]
    fn dropping_a_separate_line_during_resize_keeps_the_long_prefix_silent() {
        for (reply, expected) in [("\r\n", vec![]), ("\r\nzebra\r\n", vec!["zebra".into()])] {
            let (mut term, mut parser, mut history) = output_reader(1001, 501);
            parser.advance(&mut term, b"\x1b[2Hz\x1b[H");
            parser.advance(&mut term, &[b'a'; 1000]);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            for (columns, rows) in [(2, 501), (2, 500), (1001, 500)] {
                term.resize(TermSize::new(columns, rows));
            }
            parser.advance(&mut term, reply.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(expected));
        }
    }

    #[test]
    fn resizing_through_a_tall_wrap_does_not_repeat_it() {
        for (motion, sizes) in [
            ("", &[(2, 511), (80, 511)][..]),
            ("\x1b[508H", &[(80, 507)]),
            ("\x1b[510H", &[(2, 509), (80, 509)]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(80, 510);
            parser.advance(&mut term, &vec![b'a'; 1000]);
            parser.advance(&mut term, b"\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(2, 510));
            parser.advance(&mut term, motion.as_bytes());
            for &(columns, rows) in sizes {
                term.resize(TermSize::new(columns, rows));
            }
            parser.advance(&mut term, b"\x1b[14;1H");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{sizes:?}");
        }
    }

    #[test]
    fn resizes_before_a_refresh_keep_the_whole_restored_word() {
        for (options, sizes) in [
            (true, &[(2, 4), (8, 4)][..]),
            (false, &[(2, 4), (8, 3)]),
            (false, &[(2, 4), (2, 3), (8, 3)]),
            (false, &[(2, 201), (8, 200)]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, sizes[0].1);
            parser.advance(&mut term, b"foo\r");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            for &(columns, rows) in sizes {
                if options {
                    term.set_options_preserving_history(Config::default());
                }
                term.resize_pulling_history(TermSize::new(columns, rows), 0);
            }
            parser.advance(&mut term, b"foz\rfoo\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["foo".into()]), "{sizes:?}");
        }
    }

    #[test]
    fn narrowing_a_long_join_reads_only_the_new_suffix() {
        for (width, length) in [(2, 804), (2, 2000), (804, 804), (1204, 1204)] {
            let (mut term, mut parser, mut history) = output_reader(width, 3);
            parser.advance(&mut term, ("a".repeat(length) + "b").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(length + 2, 3));
            if width == 2 {
                term.resize(TermSize::new(2, 3));
            }
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b"!\r\n");
            if width != 2 {
                term.resize(TermSize::new(2, 3));
            }
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["!".into()]));
        }
    }

    #[test]
    fn rewrapping_an_unchanged_prefix_preserves_a_distant_edit() {
        let (mut term, mut parser, mut history) = output_reader(2, 404);
        let initial = "a".repeat(404) + "b\x1b[403Hx\x1b[203;2H";
        parser.advance(&mut term, initial.as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[403;2H!\x1b[203;2H");
        term.resize(TermSize::new(406, 404));
        term.resize(TermSize::new(2, 404));
        parser.advance(&mut term, b"\x1b[404H");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["!".into()]));
    }

    #[test]
    fn narrowing_a_join_still_reports_changes_inside_the_prefix() {
        for (width, edit, changed, tail) in [
            (804, "\x1b[Dc", vec![], "c!"),
            (404, "\rNEW\x1b[406G", vec!["NE".into(), "Wa".into()], "!"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 3);
            parser.advance(&mut term, ("a".repeat(width) + "b").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(width + 2, 3));
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, edit.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            term.resize(TermSize::new(2, 3));
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(changed));
            term.resize(TermSize::new(width, 3));
            parser.advance(&mut term, b"!\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![tail.into()]));
        }
    }

    #[test]
    fn consecutive_resizes_keep_a_replacement_when_earlier_rows_fall_out() {
        for (prior, row, limit, widths) in [
            ("x".repeat(402) + "\r\n", 4, 1000, &[198, 2][..]),
            ("x".repeat(202) + "\r\n", 3, 1000, &[198, 2, 200]),
            ("\r\n".repeat(70), 1, 50, &[198, 2]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(200, 21);
            term.grid_mut().update_history(limit);
            parser.advance(&mut term, format!("{prior}\x1b[{}Hb", row + 1).as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let replacement = format!("\x1b[{row}H{}b", "a".repeat(200));
            parser.advance(&mut term, replacement.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for &width in widths {
                term.resize(TermSize::new(width, 21));
            }
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b"!\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["!".into()]));
        }
    }

    #[test]
    fn widening_keeps_every_clipped_edit_without_repeating_unchanged_rows() {
        let two = format!("\x1b[2H{}old\r\n{}\x1b[H", "a".repeat(401), "b".repeat(556));
        let wrapped = format!("xxxxxxxx\r\n{}\x1b[2H", "b".repeat(832));
        let inside = "x".repeat(808) + "\x1b[2H";
        let edits = "\x1b[102;2HNEW\x1b[200HX\x1b[H";
        let edit = "\x1b[200HX\x1b[2H";
        let both = NewOutput::Lines(vec!["aNEW".into(), "b".repeat(88) + "Xbbbbbbbbbbb"]);
        let one = NewOutput::Lines(vec!["Xbbbbbbbbbbb".into()]);
        for (text, edit, widths, jump, want) in [
            (&two, edits, &[100][..], "\x1b[13H", &both),
            (&wrapped, edit, &[100], "\x1b[11H", &one),
            (&wrapped, edit, &[3, 100], "\x1b[11H", &one),
            (&inside, "", &[100], "\x1b[11H", &NewOutput::Lines(vec![])),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 300);
            parser.advance(&mut term, text.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            for &width in widths {
                term.resize(TermSize::new(width, 300));
            }
            parser.advance(&mut term, jump.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(&out, want);
        }
    }

    #[test]
    fn widening_a_clipped_command_keeps_unrelated_edits() {
        let (mut term, mut parser, mut history) = output_reader(8, 600);
        parser.advance(&mut term, &b"abcdefgh".repeat(195));
        parser.advance(&mut term, b"\x1b[301H");
        parser.advance(&mut term, &b"old\r\n".repeat(199));
        parser.advance(&mut term, b"\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[301H");
        parser.advance(&mut term, &b"\x1b[3C!\r\n".repeat(199));
        parser.advance(&mut term, b"\x1b[200Habcdefgh");
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"ij\r\n\x1b[201HXX\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
        term.resize(TermSize::new(16, 600));
        parser.advance(&mut term, b"\x1b[402H");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        let mut expected = vec!["!".to_owned(); 200];
        expected[0] = "XX".into();
        assert_eq!(out, NewOutput::Lines(expected));
    }

    #[test]
    fn restoring_a_clipped_edit_does_not_commit_an_intermediate_replacement() {
        for (length, narrow) in [(1600, 5), (1592, 3)] {
            let (mut term, mut parser, mut history) = output_reader(8, 620);
            let text = format!("\x1b[2Hb\r\n{}\x1b[2;2H", "c".repeat(length));
            parser.advance(&mut term, text.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[Haaaaaaaab");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\x1b[200HX\x1b[2;2H");
            for width in [12, narrow, 8] {
                term.resize(TermSize::new(width, 620));
            }
            parser.advance(&mut term, b"!\r\n\x1b[203H");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["!".into(), "Xccccccc".into()]));
        }
    }

    #[test]
    fn resizing_a_long_redraw_keeps_cold_history_bounded() {
        let mixed = "wip\x1b[2J\x1b[H";
        for (start, end, widths) in [
            ("A\r\n\x1b[H", "", &[5][..]),
            (mixed, "\r\n\x1b[HX", &[80]),
            (mixed, "\r\n\x1b[HX", &[2, 80]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 4);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, start.as_bytes());
            parser.advance(&mut term, &[b'x'; 4096]);
            parser.advance(&mut term, end.as_bytes());
            let hot = term.grid().hot_history_rows() as u64;
            assert!(term.grid().cold_store().unwrap().rows() > hot);
            for &width in widths {
                let before = term.grid().cold_stats().promote.rows;
                term.resize(TermSize::new(width, 4));
                assert!(term.grid().cold_stats().promote.rows - before <= hot + 4);
            }
            assert_eq!(term.grid().cold_fallback_reads(), 0);
            if end.is_empty() {
                assert!(term.grid().cold_store().unwrap().rows() > hot);
            } else {
                parser.advance(&mut term, b"\x1b[H\x1b[2J");
                let (_, NewOutput::Lines(lines)) =
                    history.read(term.output_snapshot(), Some(seen), None)
                else {
                    panic!()
                };
                assert_eq!(lines.concat(), "x".repeat(4096 - 4));
            }
        }
    }

    #[test]
    fn narrowing_before_a_wide_glyph_keeps_completed_history() {
        let (mut term, mut parser, mut history) = output_reader(6, 4);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"wip\x1b[2J\x1b[H");
        parser.advance(&mut term, &[b'x'; 1230]);
        parser.advance(&mut term, "x界xxx".as_bytes());
        parser.advance(&mut term, &[b'x'; 1548]);
        parser.advance(&mut term, b"\r\n\x1b[HX");
        term.resize(TermSize::new(2, 4));
        term.resize(TermSize::new(60, 4));
        parser.advance(&mut term, b"\x1b[H\x1b[2J");
        let (_, NewOutput::Lines(lines)) = history.read(term.output_snapshot(), Some(seen), None)
        else {
            panic!()
        };
        assert!(
            lines
                .concat()
                .starts_with(&format!("{}界", "x".repeat(1231)))
        );
    }

    #[test]
    fn narrowing_over_blank_rows_preserves_the_last_break_and_redraws() {
        let completed = "123456\r\n\r\n\r\n\x1b[H";
        let redraw = "abcdef\r\nfoo\r\nbar\r\n\x1b[3H   \x1b[2H   \x1b[H123456";
        let lines = vec!["12".into(), "34".into(), "56".into()];
        for (write, want) in [(completed, lines), (redraw, vec![])] {
            let (mut term, mut parser, mut history) = output_reader(6, 4);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, write.as_bytes());
            term.resize(TermSize::new(2, 4));
            parser.advance(&mut term, b"\x1b[H\x1b[2J");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(want));
        }
    }

    #[test]
    fn reflow_keeps_completed_text_across_the_hot_ring_boundary() {
        use alacritty_terminal::grid::{ColdConfig, cold::codec::Caps, with_cold_config};

        let cold = ColdConfig {
            hot: Some(1),
            caps: Caps::PRODUCT,
        };
        let (mut term, mut parser, mut history) =
            with_cold_config(Some(cold), || output_reader(2, 4));
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"abcdefghijkl\r\n\x1b[HX");
        term.resize(TermSize::new(4, 4));
        parser.advance(&mut term, b"\x1b[H\x1b[2J");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(
            out,
            NewOutput::Lines(vec!["abcd".into(), "ef".into(), "ijkl".into()])
        );
    }

    #[test]
    fn consecutive_clears_keep_unfinished_prompts_silent() {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, &b"wip\x1b[2J\x1b[H".repeat(201));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
    }

    #[test]
    fn clearing_an_empty_viewport_leaves_new_output_readable() {
        let (mut term, mut parser, mut history) = output_reader(8, 4);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"x\r\n\x1b[H \x1b[H\x1b[2JOK\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["OK".into()]));
    }

    #[test]
    fn extending_a_redraw_at_the_limit_keeps_the_gap_readable() {
        let gap = OUTPUT_READ_ROWS as usize * 2;
        for edit in ["\x1b[2H!", "\x1b[3H123456789\x1b[H!"] {
            let (mut term, mut parser, mut history) = output_reader(8, gap + 2);
            parser.advance(&mut term, format!("\x1b[{gap}H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"ok\r\nx\r\n");
            for row in (3..=gap + 1).rev().step_by(2) {
                parser.advance(&mut term, format!("\x1b[{row}H!").as_bytes());
            }
            parser.advance(&mut term, format!("{edit}\x1b[H\x1b[2J").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["ok".into()]), "{edit:?}");
        }
    }

    #[test]
    fn editing_part_of_a_wrapped_redraw_keeps_the_rest_silent_on_clear() {
        let both = &["ok", "end"][..];
        for (edit, want) in [
            ("\x1b[2;3r\x1b[T\x1b[r", both),
            ("\x1b[3;5r\x1b[T\x1b[r", &["ok"]),
            ("\x1b[?69h\x1b[1;3s\x1b[2;3r\x1b[T\x1b[r\x1b[?69l", both),
            ("\x1b[?69h\x1b[1;3s\x1b[3;4r\x1b[T\x1b[r\x1b[?69l", both),
            ("\x1b[2H\x1b[2K\x1b[H", both),
            ("\x1b[2HZZZZZ\x1b[H", both),
            ("\x1b[2H\r\n\x1b[H", &["ok", "ABCD", "end"]),
            ("\x1b[2H\r\n\x1b[HX", &["ABCD", "end"]),
            ("\x1b[1;2H\u{301}", &["end"]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(4, 6);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(
                &mut term,
                b"ok\r\none\r\ntwo\r\ntri\r\nend\r\n\x1b[2HABCDEFGHIJKL",
            );
            parser.advance(&mut term, format!("{edit}\x1b[2J").as_bytes());
            let (_, NewOutput::Lines(out)) = history.read(term.output_snapshot(), Some(seen), None)
            else {
                panic!()
            };
            assert_eq!(out, want, "{edit:?}");
        }
    }

    #[test]
    fn a_wide_repaint_stays_complete_only_if_it_wraps_again() {
        for (text, repaint, finish, want) in [
            ("c界", "c界  y", "", "c界"),
            ("c界", "c界", "  y", "c界"),
            ("c界", "c文  y", "", "c"),
            ("c界\u{301}", "c界\u{301}", "", "c"),
            ("\x1b[?2027h⌚\u{fe0e}界", "⌚\u{fe0e}界", "", "⌚\u{fe0e}"),
            (
                "\x1b[?2027h⌚\u{fe0e}界",
                "⌚\u{fe0e}界  y",
                "",
                "⌚\u{fe0e}界",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(5, 4);
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            let bytes = format!(
                "\x1b[1;3H{text}  y\r\n\x1b[?69h\x1b[1;2s\x1b[T\x1b[?69l\x1b[1;3H{repaint}"
            );
            parser.advance(&mut term, bytes.as_bytes());
            if !finish.is_empty() {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
                parser.advance(&mut term, finish.as_bytes());
            }
            parser.advance(&mut term, b"\x1b[H\x1b[2J");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(vec![want.into(), "y".into()]),
                "{repaint}"
            );
        }
    }

    fn cleared_margin_output(text: &str, edit: &str) -> NewOutput {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let bytes = format!("\x1b[?69h\x1b[1;10s{text}{edit}\x1b[H\x1b[2J$ ");
        parser.advance(&mut term, bytes.as_bytes());
        history.read(term.output_snapshot(), Some(seen), None).1
    }

    #[test]
    fn an_unfinished_overwrite_does_not_replay_a_completed_suffix() {
        let clear = b"\x1b[?69h\x1b[12;13s\x1b[S\x1b[?69l\x1b[HXX\x1b[2J";
        for (append, want) in [("", vec![]), ("\x1b[1;16Hready\r\n", vec!["ready".into()])] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, b"OK secret\r\n\x1b[1;10H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, append.as_bytes());
            parser.advance(&mut term, clear);
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(want));
        }
    }

    #[test]
    fn clipping_both_wide_glyphs_preserves_completed_spaces() {
        let out = cleared_margin_output("foo  bar\r\n\x1b[3G界界", "\x1b[4;5s\x1b[S");
        assert_eq!(out, NewOutput::Lines(vec!["foo  bar".into()]));
    }

    #[test]
    fn shifting_text_and_spaces_keeps_completed_word_breaks() {
        for (text, edit, want) in [
            ("a bc\r\n", "2P", "a c"),
            ("a bc\r\n", "2@", "a  c"),
            ("a  c\r\n", "P", "a  c"),
        ] {
            let out = cleared_margin_output(text, &format!("\x1b[T\x1b[1;3s\x1b[2;2H\x1b[{edit}"));
            assert_eq!(out, NewOutput::Lines(vec![want.into()]), "{edit}");
        }
    }

    #[test]
    fn narrowing_a_replacement_restores_only_the_completed_space() {
        for (old, want) in [("X ", "foo bar"), ("界", "foobar")] {
            let text = format!("\x1b[?2027hfoo{old}bar\r\n");
            let out = cleared_margin_output(&text, "\x1b[T\x1b[2;4H⌚\u{fe0e}");
            assert_eq!(out, NewOutput::Lines(vec![want.into()]), "{old}");
        }
    }

    #[test]
    fn clearing_after_a_margin_scroll_keeps_completed_output() {
        let move_bar = "\x1b[6;8s\x1b[S";
        for (text, scroll, want) in [
            ("done\r\n", "\x1b[T\x1b[2Hd", vec!["done".into()]),
            ("done\r\n", "\x1b[T\x1b[100;2;1;2;1$x", vec!["done".into()]),
            ("coat\r\n", "\x1b[T\x1b[99;2;1;2;2$x", vec!["cat".into()]),
            (
                "coat\r\ncX",
                "\x1b[T\x1b[3;1;3;2;1;2;1;1$v",
                vec!["cat".into()],
            ),
            (
                "coat\r\n",
                "\x1b[T\x1b[2;1;2;1;1;2;2;1$v",
                vec!["cat".into()],
            ),
            ("coat\r\n", "\x1b[T\x1b[2HcXat", vec!["cat".into()]),
            ("foo界bar\r\n", "\x1b[T\x1b[2;4HX", vec!["foobar".into()]),
            ("foo界bar\r\n", "\x1b[T\x1b[2;5HX", vec!["foobar".into()]),
            ("été\r\n", "\x1b[T\x1b[2Hé", vec!["été".into()]),
            (
                "e\u{301}x\r\n",
                "\x1b[T\x1b[2He\u{301}",
                vec!["e\u{301}x".into()],
            ),
            ("ex\r\n", "\x1b[T\x1b[2He\u{301}", vec!["x".into()]),
            (
                "\x1b[?2027h⌚\u{fe0e}now\r\n",
                "\x1b[T\x1b[2H⌚\u{fe0e}n",
                vec!["⌚\u{fe0e}now".into()],
            ),
            ("done now\r\n", "\x1b[T", vec!["done now".into()]),
            (
                "a b\r\n",
                "\x1b[T\x1b[1;2s\x1b[2;2H\x1b[@",
                vec!["a b".into()],
            ),
            (
                "a b\r\n",
                "\x1b[T\x1b[1;2s\x1b[2;2H\x1b[P",
                vec!["a b".into()],
            ),
            ("foo  bar\r\n", "\x1b[4;5s\x1b[S", vec!["foo  bar".into()]),
            ("foo  \r\n     bar\r\n", move_bar, vec!["foo  bar".into()]),
            (
                "foo\t\r\n    bar\r\n",
                "\x1b[5;7s\x1b[S",
                vec!["foo\tbar".into()],
            ),
            ("foo\r\n     bar\r\n", move_bar, vec!["foobar".into()]),
            ("fooxxbar\r\n", "\x1b[4;5s\x1b[S", vec!["foobar".into()]),
            (
                "foo  bar\r\n\x1b[4Gxx",
                "\x1b[4;5s\x1b[S",
                vec!["foobar".into()],
            ),
            ("a b\r\n", "\x1b[T\x1b[2;2H\x1b[X", vec!["a b".into()]),
            ("a bc\r\n", "\x1b[T\x1b[2;2H\x1b[2X", vec!["a c".into()]),
            ("a b\r\n", "\x1b[T\x1b[2;2;2;2$z", vec!["a b".into()]),
            ("coat\r\n", "\x1b[T\x1b[2;2;2;2${", vec!["cat".into()]),
            ("done\r\n$ ", "\x1b[T", vec!["done".into()]),
            ("done\r\n\x1b[15G$ ", "\x1b[T", vec!["done".into()]),
            ("one\r\n\x1b[H$  ", "\x1b[T", vec![]),
            ("one\r\ntwo\r\n\x1b[H$  ", "\x1b[T", vec!["two".into()]),
            (
                "one\r\ntwo\r\n\x1b[H$  ",
                "\x1b[T\x1b[S",
                vec!["two".into()],
            ),
        ] {
            assert_eq!(cleared_margin_output(text, scroll), NewOutput::Lines(want));
        }
    }

    #[test]
    fn widening_can_leave_fewer_saved_rows_above_the_reader() {
        let lines = "123456789012345\r\n".repeat(OUTPUT_READ_ROWS as usize / 2 + 1);
        for (action, finish, want) in [
            ("result\r", "\n", "result"),
            ("\x1b[2L\x1b[104;6H", " ready\r\n", "ready"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(10, 305);
            parser.advance(&mut term, format!("\x1b[102Hbravo\r\n{lines}").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(20, 305));
            parser.advance(&mut term, format!("\x1b[102H{action}").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![want.into()]));
        }
    }

    #[test]
    fn resizing_keeps_edits_crossing_the_saved_rows() {
        let wide = "a".repeat(410) + "old\r";
        let clipped = "a\r\n".repeat(10) + &"a".repeat(760) + "old\r\nkeep\x1b[11H";
        let edited = format!("\x1b[H{}\x1b[761GNEW\r", "b\r\n".repeat(10));
        let replace = "\x1b[411GNEW\r";
        let finish = "\x1b[24H\r\n";
        let below = "123456789012345\r\n".repeat(101) + "bravo\x1b[H";
        let narrow = "1234567890\r\n".repeat(100) + "old\x1b[H";
        let twice = "12345678901234567890\r\n".repeat(66) + "\x1b[H";
        let short = ("a".repeat(80) + "\r\n").repeat(55) + "\x1b[57Hstatus\x1b[H";
        let normal = |widths| {
            (
                80,
                60,
                short.as_str(),
                "\x1b[56HLOST\x1b[H",
                widths,
                "\x1b[59H",
                "\r\n",
                "LOST",
            )
        };
        for (width, height, text, edit, widths, jump, finish, want) in [
            (
                24,
                205,
                "123456789012345\r\n123456789012345\x1b[204Hbravo\x1b[4H",
                "",
                &[12][..],
                "\x1b[205;6H",
                " ready\r\n",
                "ready",
            ),
            (
                10,
                205,
                below.as_str(),
                "",
                &[20][..],
                "\x1b[102;6H",
                " ready\r\n",
                "ready",
            ),
            (
                10,
                205,
                "\x1b[200H1234567890abcdef\x1b[H",
                "\x1b[200Hresult\x1b[H",
                &[20],
                "\x1b[200H",
                "\n",
                "result7890abcdef",
            ),
            (
                10,
                205,
                narrow.as_str(),
                "\x1b[101Hnew\x1b[H",
                &[5],
                "\x1b[201H",
                "\r\n",
                "new",
            ),
            (
                8,
                405,
                twice.as_str(),
                "\x1b[166H\x1b[2KRESULT\x1b[H",
                &[6, 20],
                "\x1b[56H",
                "\r\n",
                "RESULT",
            ),
            (
                40,
                205,
                "\x1b[199H12345678a\x1b[H",
                "\x1b[200HLOST\x1b[H",
                &[8],
                "\x1b[201H",
                "\r\n",
                "LOST",
            ),
            (
                40,
                205,
                "\x1b[204H12345678901234567\r\nold\x1b[7H",
                "\x1b[205HNEW\x1b[7H",
                &[8],
                "\x1b[205H",
                "\r\n",
                "NEW",
            ),
            (420, 24, "a", "\x1b[401GZ", &[421, 2], "\r", "\n", "Z"),
            (420, 24, &wide, replace, &[421, 2], "\r", finish, "NE\nW"),
            (420, 24, &wide, replace, &[2, 3, 2], "\r", finish, "NE\nW"),
            (
                800,
                400,
                &clipped,
                &edited,
                &[4, 2],
                "",
                "\x1b[396H",
                "NE\nW",
            ),
            (
                8,
                6,
                "aaaaaaaaaa\r\nold\r\nNEW\x1b[H",
                "\x1b[3HNEW\x1b[H",
                &[2, 8],
                "\r",
                "\x1b[4H",
                "NEW",
            ),
            normal(&[20][..]),
            normal(&[7]),
            normal(&[81, 20, 100, 7, 20]),
        ] {
            for refresh in [false, true] {
                let (mut term, mut parser, mut history) = output_reader(width, height);
                parser.advance(&mut term, text.as_bytes());
                let (mut seen, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, edit.as_bytes());
                if refresh {
                    (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
                }
                for &new_width in widths {
                    term.resize(TermSize::new(new_width, height));
                }
                parser.advance(&mut term, jump.as_bytes());
                let (seen, old) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(old, NewOutput::Lines(vec![]));
                parser.advance(&mut term, finish.as_bytes());
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(
                    out,
                    NewOutput::Lines(want.lines().map(str::to_owned).collect()),
                    "{edit:?} {refresh}"
                );
            }
        }
    }

    #[test]
    fn narrowing_after_a_scroll_keeps_an_old_status_line_silent() {
        let (mut term, mut parser, mut history) = output_reader(40, 250);
        let lines = format!("\r\n{}", "a".repeat(40)).repeat(3);
        parser.advance(&mut term, lines.as_bytes());
        parser.advance(&mut term, b"\x1b[240Hold\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[250H\r\n\x1b[H");
        term.resize(TermSize::new(8, 250));
        parser.advance(&mut term, b"\x1b[250H\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec![]));
    }

    #[test]
    fn narrowing_skips_old_rows_between_distant_edits() {
        let (mut term, mut parser, mut history) = output_reader(80, 60);
        let rows = ("a".repeat(80) + "\r\n").repeat(55);
        parser.advance(&mut term, rows.as_bytes());
        parser.advance(&mut term, b"\x1b[57Hstatus\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[56HB\x1b[33H\x1b[2KA\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        term.resize(TermSize::new(6, 60));
        parser.advance(&mut term, b"\x1b[59H\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["A".into(), "B".into()]));
    }

    #[test]
    fn moving_a_status_line_below_the_saved_rows_keeps_its_prefix_silent() {
        for (height, row, grow, movement) in [
            (4, 1, 205, "\x1b[200T\x1b[201;6H"),
            (
                4,
                2,
                205,
                "\x1b[?69h\x1b[1;10s\x1b[199T\x1b[?69l\x1b[201;6H",
            ),
            (200, 200, 200, "\x1b[1;199r\x1b[S\x1b[r\x1b[200;6H"),
            (200, 1, 200, "\x1b[199T\x1b[1;199r\x1b[S\x1b[r\x1b[200;6H"),
            (
                200,
                2,
                200,
                "\x1b[?69h\x1b[1;10s\x1b[198T\x1b[?69l\x1b[1;199r\x1b[S\x1b[r\x1b[200;6H",
            ),
            (200, 200, 205, "\x1b[T\x1b[201;6H"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(40, height);
            parser.advance(&mut term, format!("\x1b[{row}Hbravo\x1b[H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(40, grow));
            parser.advance(&mut term, movement.as_bytes());
            let (seen, old) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(old, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b" ready\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec!["ready".into()]));
        }
    }

    #[test]
    fn narrowing_does_not_repeat_a_rewrapped_status_line() {
        for (status, finish, want) in [
            ("      OKb", "\r\n", vec![]),
            ("\x1b[2Kabcdefghb", "\r\n", vec![]),
            ("\x1b[2KabcdefghX", "\r\n", vec!["Xravo".into()]),
            ("abcdefghX", "\x1b[T\r\n", vec![]),
            ("12:34 OKX", "\x1b[T\r\n", vec![]),
            ("12:34 OKb", "\r\n", vec![]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, b"123456\r\nbravo");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{status}\x1b[2;6H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            term.resize(TermSize::new(7, 4));
            parser.advance(&mut term, finish.as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(want), "{status}");
        }
    }

    #[test]
    fn widening_an_erased_line_that_still_wraps_keeps_the_cursor_prefix() {
        for (width, want) in [
            (9, vec!["read".into(), "y".into()]),
            (10, vec!["ready".into()]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, b"123456\r\nbravo");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[H\x1b[2Kabcdefghb\x1b[2;6H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            term.resize(TermSize::new(width, 4));
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b" ready\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(want));
        }
    }

    #[test]
    fn reflow_keeps_both_ends_of_a_tall_read_window() {
        let height = OUTPUT_READ_ROWS as usize + 5;
        for (wraps, row, edit, widths, position, text) in [
            (1, 200, "\x1b[2Kabcdefghb", &[7, 16, 7][..], "201;4", "!"),
            (1, 201, "\x1b[2Kabcdefghb", &[16, 7], "202;4", "!"),
            (1, 202, " 9:34 OKb", &[16, 17], "200;11", "!"),
            (1, 200, "", &[6, 7, 16, 14], "199;9", "YY"),
            (6, 202, "", &[16, 17], "196;11", "!"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, height);
            let middle = vec!["12345678lmnop"; wraps].join("\r\n");
            let initial = format!("\x1b[20H{middle}\x1b[{row}H11111111zz\x1b[H123456\r\nbravo");
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{edit}\x1b[2;6H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for &width in widths {
                term.resize(TermSize::new(width, height));
            }
            parser.advance(&mut term, b"\x1b[100H");
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{row}");
            parser.advance(&mut term, format!("\x1b[{position}H{text}\r\n").as_bytes());
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![text.into()]), "{row}");
        }
    }

    #[test]
    fn narrowing_keeps_the_wrap_between_separate_edits_quiet() {
        for second in ["222222", "b22222"] {
            let (mut term, mut parser, mut history) = output_reader(8, 5);
            parser.advance(&mut term, format!("111111\r\n{second}\r\nbravo").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[HaaaaaaaabbbbbbbbX\x1b[3;6H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            term.resize(TermSize::new(7, 5));
            parser.advance(
                &mut term,
                b"\x1b[HZ\x1b[3;7H!\x1b[2;5r\x1b[T\x1b[r\x1b[3;7H\r\n",
            );
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]), "{second}");
        }
    }

    #[test]
    fn extending_a_combining_sequence_keeps_the_joined_prefix_silent() {
        let (mut term, mut parser, mut history) = output_reader(8, 4);
        parser.advance(&mut term, "123456\r\ne\u{301}ravo".as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(
            &mut term,
            "\x1b[Habcdefghe\u{301}\u{300}\x1b[2;6H".as_bytes(),
        );
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        term.resize(TermSize::new(16, 4));
        parser.advance(&mut term, b"\r");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["e\u{301}\u{300}ravo".into()]));
    }

    #[test]
    fn returning_to_an_edited_wrap_reads_the_replacement() {
        for (initial, edit, widths, want) in [
            ("12345678bravo", "XXXX", &[][..], "XXXX5678"),
            ("12345678bravo", "\x1b[2KabcdefghX", &[], "abcdefgh"),
            ("12345678\r\nbravo", "\x1b[2KabcdefghX", &[], "abcdefgh"),
            ("123456\r\nbravo", "abcdefghX", &[], "abcdefgh"),
            ("123456\r\nbravo", "abcdefghX", &[7], "abcdefg"),
            ("123456\r\nbravo", "\x1b[2KabcdefghX", &[7], "abcdefg"),
            ("abcd\r\nbravo", "abcdefghX", &[12, 7], "efg"),
            ("123456\r\nbravo", "abcdefghX", &[16], "Xravo"),
            ("1\r\nbravo", " 9:34 OKX", &[16], "Xravo"),
            (
                "123456\r\nbravo",
                "\x1b[2KabcdefghX",
                &[16],
                "abcdefghXravo",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{edit}\x1b[2;6H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            for &width in widths {
                term.resize(TermSize::new(width, 4));
            }
            if term.grid().columns() <= 8 {
                parser.advance(&mut term, b"\x1b[H");
            }
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                out,
                NewOutput::Lines(vec![want.into()]),
                "{initial:?} {widths:?}"
            );
        }
    }

    #[test]
    fn wrapping_an_unchanged_line_after_widening_does_not_count_it() {
        let (mut term, mut parser, mut history) = output_reader(4, 202);
        parser.advance(&mut term, b"abcdefgh");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(8, 202));
        parser.advance(&mut term, &b"   x\r\n".repeat(199));
        parser.advance(&mut term, b"DONE\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        let mut expected = vec!["x".into(); 199];
        expected.push("DONE".into());
        assert_eq!(out, NewOutput::Lines(expected));
    }

    #[test]
    fn only_a_rewritten_wrap_counts_towards_the_output_limit() {
        let limit = OUTPUT_READ_ROWS as usize;
        for (edit, want) in [
            ("123456  a", NewOutput::Lines(vec!["a".into(); limit])),
            ("abcdefgha", NewOutput::Many(OUTPUT_READ_ROWS + 1)),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, b"123456\r\nb");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[H{edit}").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\x1b[H");
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\r\n\r\n");
            parser.advance(&mut term, &b"a\r\n".repeat(limit - 1));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, want, "{edit:?}");
        }
    }

    #[test]
    fn an_edited_middle_row_keeps_its_start_across_refreshes_and_resizes() {
        for (tail, row, height, intermediate, width, jump, want) in [
            ("IJKL", 2, 6, Some(6), 24, "", "aYYdefghIJKL"),
            ("IJKLMNOPQRST", 3, 6, Some(10), 30, "", "IYYLMNOPQRST"),
            ("IJKL", 2, 4, None, 24, "", "aYYdefghIJKL"),
            ("IJKL", 2, 4, None, 24, "\r", "12345678aYYdefghIJKL"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, height);
            parser.advance(&mut term, format!("12345678abcdefgh{tail}\r\n").as_bytes());
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{row};2HYY").as_bytes());
            if let Some(columns) = intermediate {
                term.resize(TermSize::new(columns, height));
            } else {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            }
            term.resize(TermSize::new(width, height));
            parser.advance(&mut term, jump.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![want.into()]), "{intermediate:?}");
        }
    }

    #[test]
    fn editing_a_continuation_keeps_the_joined_prefix_silent() {
        for height in [4, OUTPUT_READ_ROWS as usize + 5] {
            for (tail, edit, jump, want) in [
                ("abcdef", "\x1b[2XYY", "\x1b[1;9H", "YYcdef"),
                ("abcdef", "YY", "\x1b[1;9H", "YYcdef"),
                (" abcdef", "YY", "\x1b[1;9H", "YYbcdef"),
                ("abcdef", "\x1b[CYY", "\x1b[1;9H", "aYYdef"),
                ("abcdef", "\x1b[CYY", "\x1b[H", "12345678aYYdef"),
                (" abcdef", "YY", "", "YYbcdef"),
                ("abcdef", "\x1b[CYY", "", "aYYdef"),
                ("abcdefghIJKL", "\x1b[CYY", "", "aYYdefghIJKL"),
                ("abcdefghIJKL", "\x1b[CYY", "\x1b[H", "12345678aYYdefghIJKL"),
            ] {
                let out = after_distant_reflow(
                    8,
                    height,
                    &format!("12345678{tail}\r\n"),
                    &format!("\x1b[2H{edit}"),
                    20,
                    jump,
                );
                assert_eq!(out, NewOutput::Lines(vec![want.into()]));
            }
        }
    }

    #[test]
    fn output_after_a_resize_can_repeat_discarded_rows() {
        for (refresh, restore) in [(false, false), (true, false), (false, true)] {
            let (mut term, mut parser, mut history) = output_reader(20, 4);
            parser.advance(&mut term, b"\x1b[3;1Hdone\x1b[H");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(20, 2));
            if refresh {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
            }
            if restore {
                term.resize(TermSize::new(20, 4));
            }
            parser.advance(&mut term, b"\r\n\r\ndone again\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec!["done again".into()]));
        }
    }

    #[test]
    fn reflow_keeps_submitted_input_out_of_the_result() {
        for (before, after, interrupted) in [(20, 8, false), (8, 20, false), (20, 8, true)] {
            let (mut term, mut parser, mut history) = output_reader(before, 4);
            parser.advance(&mut term, b"echo ready");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, b"\r\n");
            if interrupted {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
                term.resize(TermSize::new(after, 4));
                parser.advance(&mut term, b"rea");
                term.resize(TermSize::new(before, 4));
                parser.advance(&mut term, b"dy\r\n");
            } else {
                parser.advance(&mut term, b"ready\r\n");
                term.resize(TermSize::new(after, 4));
            }
            let command = (!interrupted).then(|| term.grid().marked_line_end(input));
            let (_, output) = history.read(term.output_snapshot(), Some(seen), command);
            assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
        }
    }

    #[test]
    fn redrawing_a_submitted_command_keeps_only_the_result() {
        for (before, after, typed, redraw) in [
            (40, 40, "status\r\n$ pw", "\x1b[A\r\n\x1b[5Gd"),
            (
                40,
                40,
                "status\r\n$ pw",
                "\x1b[?69h\x1b[1;10s\x1b[T\x1b[?69l",
            ),
            (8, 16, "status\r\nabcdefghijklmnopqr", "\x1b[2A"),
            (8, 16, "status\r\nabcdefghij", "\x1b[A"),
            (8, 10, "echo abctail\r", "\r\n"),
            (8, 8, "echo abctail", "\x1b[A\r\n"),
            (8, 8, "echo abctail", "\x1b[A\r\n\x1b[4C "),
            (8, 8, "echo abctail", "\x1b[A\x1b[2K\x1b[B"),
            (8, 8, "echo ready", "\x1b[Hcmd\x1b[J"),
            (8, 12, "123456789\r\nlonger command", "\x1b[2;1Hcmd\x1b[J"),
            (12, 8, "123456789\r\ncmd", "\x1b[2;1H9\r\n\x1b[3;4H"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(before, 4);
            parser.advance(&mut term, typed.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            term.resize(TermSize::new(after, 4));
            parser.advance(&mut term, redraw.as_bytes());
            parser.advance(&mut term, b"\r\nready\r\n");
            let end = term.grid().marked_line_end(input);
            let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(output, NewOutput::Lines(vec!["ready".into()]), "{typed:?}");
        }
    }

    #[test]
    fn widening_after_moving_up_keeps_the_reply_to_a_shortened_command() {
        for (height, typed, before, end, after) in [
            (4, "status\r\nabcdefghij", "\x1b[A", 1, "\x1b[A"),
            (5, "0123456789\r\nabcdefghij", "\x1b[3A", 1, ""),
            (
                5,
                "01234567890123456\r\nabcdefghijklmnopqr",
                "\x1b[4A",
                3,
                "\x1b[B",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, height);
            parser.advance(&mut term, typed.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, before.as_bytes());
            term.resize(TermSize::new(16, height));
            assert_eq!(term.grid().marked_line_end(input), end, "{typed:?}");
            parser.advance(&mut term, after.as_bytes());
            parser.advance(&mut term, b"\r\nready\r\n");
            let end = term.grid().marked_line_end(input);
            let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(out, NewOutput::Lines(vec!["ready".into()]), "{typed:?}");
        }
    }

    #[test]
    fn submitting_a_command_preserves_text_below_it() {
        for refresh in [true, false] {
            let (mut term, mut parser, mut history) = output_reader(40, 4);
            parser.advance(&mut term, b"pwd\r\nbackground\x1b[1;4H");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, b"\r\n\x1b[10C");
            if refresh {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
            }
            parser.advance(&mut term, b" ready\r\n");
            let (_, output) = history.read(
                term.output_snapshot(),
                Some(seen),
                (!refresh).then_some(input),
            );
            assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
        }
    }

    #[test]
    fn a_submitted_command_does_not_hide_a_matching_result() {
        for (typed, reply, want) in [
            ("pwd", "\r\n\x1b[1;1;1;3;1;2;1;1$v\r\n", "pwd"),
            ("123456789", "\r\n\x1b[2T12345678\r\n", "12345678"),
            (
                "\x1b[2;1Hready\x1b[Hecho abc",
                "tail!\x1b[A\r\nready\r\n",
                "ready",
            ),
            ("xxxxxxxxx\x1b[Hcmd", "\r\nxyz\r\n", "xyz"),
            ("echo abctail\x1b[A", "\r\n\x1b[4C yes\r\n", "yes"),
            ("echo abctail\x1b[A", "\r\ntail\r\n", "tail"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, typed.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, reply.as_bytes());
            let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(input));
            assert_eq!(output, NewOutput::Lines(vec![want.into()]));
        }
    }

    #[test]
    fn a_command_that_stays_cold_does_not_count_as_a_reply() {
        let (mut term, mut parser, mut history) = output_reader(2, 4);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, &[b'x'; 560]);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"\x1b[A\r\n\r\n");
        parser.advance(&mut term, &b"y\r\n".repeat(260));
        term.resize(TermSize::new(606, 4));
        let end = term.grid().marked_line_end(input);
        let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
        assert_eq!(out, NewOutput::Many(260));
    }

    #[test]
    fn widening_a_submitted_command_keeps_its_wrapped_prefix_silent() {
        for (length, gap, reply, widths, height) in [
            (404, "", "B", &[410][..], 4),
            (600, "", "B", &[606], 4),
            (600, "", "B", &[3, 606], 4),
            (600, "", &"y".repeat(600), &[1210], 4),
            (560, "\r\n", &"y".repeat(520), &[606], 4),
            (1030, "\r\n", "okay", &[12, 5], 20),
        ] {
            let (mut term, mut parser, mut history) = output_reader(2, 4);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, &vec![b'x'; length]);
            let input = term.mark_cursor_line();
            assert_eq!(term.grid().cold_stats().promote.rows, 0);
            parser.advance(&mut term, format!("\x1b[A\r\n{gap}{reply}\r\n").as_bytes());
            for &width in widths {
                term.resize(TermSize::new(width, height));
            }
            let end = term.grid().marked_line_end(input);
            let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(out, NewOutput::Lines(vec![reply.into()]));
        }
    }

    #[test]
    fn a_delayed_wrap_does_not_read_the_start_of_a_long_command() {
        let rows = OUTPUT_READ_ROWS as usize;
        for (typed, late, up, widen) in [
            (rows, 1, 1, false),
            (0, rows + 2, rows + 2, false),
            (rows + 1, 80, 100, true),
        ] {
            let height = typed + late + 4;
            let (mut term, mut parser, mut history) = output_reader(8, height);
            parser.advance(&mut term, &vec![b'x'; typed * 8 + 1]);
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, &vec![b'y'; late * 8]);
            parser.advance(&mut term, format!("\x1b[{up}A\r\nb\r\n").as_bytes());
            if widen {
                term.resize(TermSize::new(16, height));
                let end = term.grid().marked_line_end(input);
                let (now, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
                assert_eq!(out, NewOutput::Lines(vec![]));
                seen = now;
                parser.advance(&mut term, b"\r\n");
            }
            let end = term.grid().marked_line_end(input);
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(out, NewOutput::Lines(vec!["b".into()]));
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(
                term.output_snapshot(),
                Some(seen),
                (seen.row() <= end).then_some(end),
            );
            assert_eq!(out, NewOutput::Lines(vec![]));
        }
    }

    #[test]
    fn restoring_a_command_does_not_turn_its_reply_into_a_flood() {
        let count = OUTPUT_READ_ROWS as usize;
        let long = "x".repeat(count * 8 + 1);
        for (typed, edit, width) in [
            ("pwd", "\x1b[T\r\n", 8),
            ("top\r\npwd", "\r\n\x1b[2;1H\x1b[L\x1b[M\x1b[3;1H", 8),
            ("top\r\na\tb", "\r\n\x1b[2;1H\x1b[L\x1b[M\x1b[3;1H", 8),
            (&long, "\x1b[T\r\n", 8),
            ("echo abctailmore", "\x1b[A\r\n", 4),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, typed.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, edit.as_bytes());
            parser.advance(&mut term, &b"b\r\n".repeat(count));
            term.resize(TermSize::new(width, 4));
            let end = term.grid().marked_line_end(input);
            let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(output, NewOutput::Lines(vec!["b".into(); count]));
        }
    }

    #[test]
    fn repeating_the_start_of_a_distant_command_reads_the_result() {
        let rows = OUTPUT_READ_ROWS as usize;
        let (mut term, mut parser, mut history) = output_reader(8, rows + 10);
        parser.advance(&mut term, b"result00");
        parser.advance(&mut term, &vec![b'x'; 8 * (rows + 1) + 1]);
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"\r\n");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
        parser.advance(&mut term, b"\x1b[Hresult00\r");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["result00".into()]));
    }

    #[test]
    fn narrowing_a_submitted_command_keeps_its_first_row_silent() {
        let rows = OUTPUT_READ_ROWS as usize;
        for width in [8, 16] {
            let (mut term, mut parser, mut history) = output_reader(width, rows + 5);
            parser.advance(&mut term, &vec![b'x'; (rows + 3) * 8 + 1]);
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            term.resize(TermSize::new(8, rows + 5));
            parser.advance(&mut term, b"\x1b[H\r\nb\r\n");
            let end = term.grid().marked_line_end(input);
            let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(out, NewOutput::Lines(vec!["b".into()]));
        }
    }

    #[test]
    fn scrolling_a_long_command_down_keeps_its_first_row_silent() {
        let rows = OUTPUT_READ_ROWS as usize;
        let (mut term, mut parser, mut history) = output_reader(8, rows + 4);
        parser.advance(
            &mut term,
            format!("abcdefgh{}", "x".repeat(8 * rows + 1)).as_bytes(),
        );
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(
            &mut term,
            format!("\r\n\x1b[T\x1b[2HY\x1b[{}H\x1b[2Kb\r\n", rows + 3).as_bytes(),
        );
        let end = term.grid().marked_line_end(input);
        let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(end));
        assert_eq!(out, NewOutput::Lines(vec!["Y".into(), "b".into()]));
    }

    #[test]
    fn scrolling_blank_columns_keeps_delayed_echo_silent() {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        parser.advance(&mut term, b"status\r\n$ pw");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(
            &mut term,
            b"\x1b[?69h\x1b[11;20s\x1b[T\x1b[?69l\r\n\x1b[5Gd\r\n/home\r\n",
        );
        let (_, out) = history.read(term.output_snapshot(), Some(seen), Some(input));
        assert_eq!(out, NewOutput::Lines(vec!["/home".into()]));
    }

    #[test]
    fn a_scroll_after_enter_does_not_read_the_row_above_the_command_again() {
        let (mut term, mut parser, mut history) = output_reader(40, 4);
        parser.advance(&mut term, b"ok\r\npwd");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"\r\n\x1b[T\x1b[2Kready\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(input));
        assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
    }

    #[test]
    fn a_scroll_during_a_command_redraw_keeps_the_echo_silent() {
        let (mut term, mut parser, mut history) = output_reader(8, 4);
        parser.advance(&mut term, b"echo abctail");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"\x1b[T\x1b[H\x1b[Jecho abctail");
        let end = term.grid().marked_line_end(input);
        let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
        assert_eq!(output, NewOutput::Lines(vec![]));
    }

    #[test]
    fn replacing_a_skipped_command_row_makes_it_readable() {
        for (edit, result) in [
            ("\r\n$ \x1b[2;1H\x1b[2Kbody", "body"),
            ("\x1b[3;1Hready\x1b[2;1H\x1b[M", "ready"),
            ("hi", "hi"),
            ("tail ok", "tail ok"),
            ("\x1b[4C ok", "ok"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 5);
            parser.advance(&mut term, b"echo abc");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, format!("tail\x1b[A\r\n{edit}\r\n").as_bytes());
            let end = term.grid().marked_line_end(input);
            let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(output, NewOutput::Lines(vec![result.into()]), "{edit:?}");
        }
    }

    #[test]
    fn reflow_keeps_the_untouched_tail_of_a_shortened_command_silent() {
        for (width, before, after, expected) in [
            (6, "\r\nready\r\n", "", "ready"),
            (6, "\r\n", "ready\r\n", "ready"),
            (9, "\r\nready\r\n", "", "ready"),
            (9, "\r\n", "ready\r\n", "ready"),
            (16, "hi\r\n", "", "hi"),
            (16, "h", "i\r\n", "hi"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 5);
            parser.advance(&mut term, b"echo abctail");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, b"\x1b[A\r\n");
            parser.advance(&mut term, before.as_bytes());
            term.resize(TermSize::new(width, 5));
            parser.advance(&mut term, after.as_bytes());
            let end = term.grid().marked_line_end(input);
            let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
            assert_eq!(
                output,
                NewOutput::Lines(vec![expected.into()]),
                "{width} {before:?}"
            );
        }
    }

    #[test]
    fn moving_a_submitted_command_keeps_only_the_new_cells_audible() {
        for (before, move_row) in [("\r\n/home", "\x1b[T\r\x1b[@"), ("\x1b[T\n", "\r\x1b[@")] {
            for (write, expected) in [("X", "X"), ("Xpwd", "Xpwd")] {
                let (mut term, mut parser, mut history) = output_reader(40, 4);
                parser.advance(&mut term, b"pwd");
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                let input = term.mark_cursor_line();
                parser.advance(&mut term, before.as_bytes());
                let (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
                parser.advance(&mut term, format!("{move_row}{write}\r\n").as_bytes());
                let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(output, NewOutput::Lines(vec![expected.into()]));
            }
        }
    }

    #[test]
    fn a_result_moved_over_a_wrapped_command_remains_readable() {
        for (down, refresh, resize) in [
            ("\x1b[E", false, false),
            ("\r\n", false, false),
            ("\x1b[E", true, false),
            ("\r\n", true, true),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 4);
            parser.advance(&mut term, b"echo abc");
            let (mut seen, _) = history.read(term.output_snapshot(), None, None);
            let input = term.mark_cursor_line();
            parser.advance(&mut term, format!("tail{down}ready").as_bytes());
            let mut end = Some(term.grid().marked_line_end(input));
            if refresh {
                (seen, _) = history.read(term.output_snapshot(), Some(seen), end.take());
            }
            parser.advance(&mut term, b"\x1b[2;1H\x1b[M");
            if resize {
                term.resize(TermSize::new(14, 4));
            }
            parser.advance(&mut term, b"\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), end);
            assert_eq!(
                output,
                NewOutput::Lines(vec!["ready".into()]),
                "{down:?} {refresh} {resize}"
            );
        }
    }

    #[test]
    fn resizes_between_writes_keep_an_earlier_erase() {
        for (erase, expected) in [("", "ready"), ("\x1b[2K", "foo ready")] {
            let (mut term, mut parser, mut history) = output_reader(10, 5);
            parser.advance(&mut term, b"one\r\nfoo\r\ntwo\x1b[2;1H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(
                &mut term,
                format!("{erase}foo ready\x1b[H\x1b[2K\x1b[4;1Hwrapped row\x1b[3;1H").as_bytes(),
            );
            for i in 0..=OUTPUT_READ_ROWS {
                term.resize(TermSize::new(11 - i as usize % 2, 5));
                parser.advance(&mut term, b"\r\x1b[2KX");
            }
            parser.advance(&mut term, b"\x1b[2;1H\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![expected.into()]));
        }
    }

    #[test]
    fn an_erase_after_a_wrap_stays_on_its_row_through_resize_bursts() {
        for (erase, expected) in [("", "ready"), ("\x1b[2K", "foo ready")] {
            let (mut term, mut parser, mut history) = output_reader(10, 5);
            parser.advance(&mut term, b"0123456789\r\nfoo\r\ntwo\x1b[2;1H");
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            term.resize(TermSize::new(9, 5));
            parser.advance(&mut term, format!("{erase}foo ready\x1b[4;1H").as_bytes());
            for i in 0..=OUTPUT_READ_ROWS {
                term.resize(TermSize::new(10 - i as usize % 2, 5));
                parser.advance(&mut term, b"\rX");
            }
            parser.advance(&mut term, b"\x1b[2;1H\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![expected.into()]));
        }
    }

    #[test]
    fn moving_past_a_command_releases_its_wrapped_rows() {
        let (mut term, mut parser, mut history) = output_reader(8, 5);
        parser.advance(&mut term, b"echo abctail");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"\x1b[Efirst\r\n");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), Some(input));
        parser.advance(&mut term, b"\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\x1b[2;1H\x1b[2Kbody\x1b[H\x1b[2Khead\r\n\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["head".into(), "body".into()]));
    }

    #[test]
    fn wrapping_at_a_scroll_margin_keeps_the_next_result() {
        let (mut term, mut parser, mut history) = output_reader(8, 5);
        parser.advance(&mut term, b"\x1b[2;3r\x1b[3;1Habcdefgh");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let input = term.mark_cursor_line();
        parser.advance(&mut term, b"x\x1b[4;1Hready\r\n");
        let end = term.grid().marked_line_end(input);
        let (_, output) = history.read(term.output_snapshot(), Some(seen), Some(end));
        assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
    }

    #[test]
    fn resizes_before_a_refresh_keep_the_original_reader_position() {
        let (mut term, mut parser, mut history) = output_reader(8, 4);
        parser.advance(&mut term, b"12345678901234567890\r\nbravo");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        for i in 0..=OUTPUT_READ_ROWS {
            term.resize(TermSize::new(20 + i as usize % 2, 4));
        }
        parser.advance(&mut term, b" ready\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["ready".into()]));
    }

    #[test]
    fn reflow_keeps_edits_on_their_own_line() {
        let redraw = "\x1b[2K".repeat(OUTPUT_READ_ROWS as usize) + "done\r\n";
        for (initial, edit, width, finish, expected) in [
            ("pwd\r\n/home", "", 16, "\x1b[T\r\n", ""),
            (
                "12345678abcdef",
                "\x1b[2;5H\x1b[X",
                20,
                "\x1b[1;9Hready\x1b[K\r\n",
                "ready",
            ),
            (
                "\x1b[?1049hfoo\r",
                "\x1b[@",
                13,
                "\x1b[P\x1b[3Cok\r\n",
                "ok",
            ),
            ("12345678foo", "\x1b[1;5H\x1b[2XXX", 20, "\r\n", "XX78foo"),
            (
                "ok\r\n1234567890\r",
                "\x1b[H\x1b[2J",
                16,
                "ready\r\n",
                "ready",
            ),
            (
                "1234567890\r",
                "\x1b[H\x1b[2K\x1b[B\x1b[2K\x1b[H1234567890ready",
                4,
                "\r\n",
                "1234\n5678\n90re\nady",
            ),
            ("command\r\nabc\r", "", 4, redraw.as_str(), "done"),
            ("12345678\r\nbravo\x1b[H", "\x1b[C\x1b[K", 4, "\x1b[5H", ""),
            (
                "a\r\nbravo\x1b[H",
                "\x1b[Cbcdefgh",
                4,
                "\x1b[5H",
                "bcd\nefgh",
            ),
            ("1234567890\r\nbravo\x1b[H", "\x1b[2K", 16, "\x1b[5H", ""),
            (
                "1234567890\r\nbravo\r",
                "\x1b[2Kbr",
                4,
                "avoend\r\n",
                "brav\noend",
            ),
            (
                "1234567890\r\nbravo\r",
                "\x1b[2K",
                16,
                "bravo ready\r\n",
                "bravo ready",
            ),
            (
                "abcdefghij\r",
                "\x1b[A\x1b[2K\x1b[B\x1b[2Ksuccess\r\n",
                4,
                "",
                "succ\ness",
            ),
            ("", "ok\r\n$ \x1b[H", 16, "\x1b[2J$ ", "ok"),
        ] {
            for intermediate in [8, 9] {
                let (mut term, mut parser, mut history) = output_reader(8, 5);
                parser.advance(&mut term, initial.as_bytes());
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                term.resize(TermSize::new(intermediate, 5));
                parser.advance(&mut term, edit.as_bytes());
                term.resize(TermSize::new(width, 5));
                parser.advance(&mut term, finish.as_bytes());
                let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(
                    output,
                    NewOutput::Lines(expected.lines().map(str::to_owned).collect()),
                    "{initial:?} {intermediate} {edit:?}"
                );
            }
        }
    }

    #[test]
    fn reflow_keeps_prefixes_on_their_original_side_of_a_new_wrap() {
        for (initial, edit, expected) in [
            (
                "12345678\r\nbravo\x1b[H",
                "\x1b[2Kbravo123x",
                "bravo123xravo",
            ),
            ("a\r\nbravo", "\x1b[H\x1b[Cbravo123", "bravo123ravo"),
            ("a\r\nbravo\x1b[H", "\x1b[Cbravo123", "bravo123ravo"),
            ("abcd5678\r\nxy", "\x1b[1;8H8Qend", "Qend"),
            (
                "12345678abcdefgh\x1b[H",
                "\x1b[1;5H\x1b[2XXX\x1b[2;3H\x1b[2XYY",
                "XX78abYYefgh",
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(8, 5);
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, edit.as_bytes());
            term.resize(TermSize::new(16, 5));
            parser.advance(&mut term, b"\r\n");
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(
                output,
                NewOutput::Lines(vec![expected.into()]),
                "{initial:?}"
            );
        }
    }

    #[test]
    fn narrowing_past_the_saved_rows_keeps_the_next_reply() {
        let config = Config {
            scrolling_history: 0,
            ..Config::default()
        };
        let mut term = Term::new(config, &TermSize::new(3, 300), VoidListener);
        let mut parser: Processor = Processor::new();
        let mut history = OutputHistory::default();
        parser.advance(&mut term, b"aaa\r\n");
        parser.advance(&mut term, &[b'x'; 612]);
        parser.advance(&mut term, &b"\r\ny".repeat(95));
        parser.advance(&mut term, b"\x1b[H");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(2, 300));
        parser.advance(&mut term, b"\x1b[Hok\r\n");
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["ok".into()]));
    }

    #[test]
    fn narrowing_an_evicted_line_reads_only_the_edit_in_its_tail() {
        for (width, columns, initial, expected) in [
            (12, 1, "界界界界bbbb".into(), vec!["a".into()]),
            (402, 2, "a".repeat(398) + "bbbb", vec!["aa".into()]),
            (406, 2, "a".repeat(402) + "bbbb", vec!["aa".into()]),
            (410, 2, "a".repeat(406) + "bbbb" + &"y".repeat(410), vec![]),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 2);
            term.grid_mut().update_history(2);
            parser.advance(&mut term, (initial + "\x1b[H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{}Gaa\r\n", width - 3).as_bytes());
            term.resize(TermSize::new(columns, 2));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(expected), "{width}");
        }
    }

    #[test]
    fn narrowing_twice_to_one_column_keeps_the_surviving_edit() {
        for (limit, expected) in [(2, "a"), (4, "aa")] {
            let (mut term, mut parser, mut history) = output_reader(12, 2);
            term.grid_mut().update_history(limit);
            parser.advance(&mut term, "界界界界bbbb\x1b[H".as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, b"\x1b[9Gaa\r\n");
            term.resize(TermSize::new(6, 2));
            term.resize(TermSize::new(1, 2));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![expected.into()]), "{limit}");
        }
    }

    #[test]
    fn narrowing_keeps_the_tail_of_a_replaced_line_silent() {
        let past_tail = "\x1b[26;20H\r\n";
        for (width, height, digit_groups, limit, intermediate, jump) in [
            (20, 30, 50, 225, 20, past_tail),
            (20, 30, 50, 200, 10, past_tail),
            (20, 30, 50, 30, 10, past_tail),
            (210, 2, 20, 0, 210, "\x1b[2;200H"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, height);
            term.grid_mut().update_history(limit);
            let initial = format!("old\r\n{}\x1b[2H", "0123456789".repeat(digit_groups));
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            let replacement = format!("\x1b[H{}0\x1b[2H", "x".repeat(width));
            parser.advance(&mut term, replacement.as_bytes());
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, jump.as_bytes());
            term.resize(TermSize::new(intermediate, height));
            term.resize(TermSize::new(2, height));
            let (seen, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
            parser.advance(&mut term, b"\r\n");
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(out, NewOutput::Lines(vec![]));
        }
    }

    #[test]
    fn narrowing_twice_keeps_the_original_prefix_past_the_saved_rows() {
        for (rows, height, limit) in [(62, 65, 240), (85, 100, 1000), (105, 100, 1000)] {
            for edit in ["Z", ""] {
                let (mut term, mut parser, mut history) = output_reader(10, height);
                term.grid_mut().update_history(limit);
                parser.advance(&mut term, ("a".repeat(rows * 10) + "\x1b[H").as_bytes());
                let (seen, _) = history.read(term.output_snapshot(), None, None);
                let write = format!("\x1b[{};10H{edit}\r\n", rows.min(height));
                parser.advance(&mut term, write.as_bytes());
                term.resize(TermSize::new(3, height));
                term.resize(TermSize::new(2, height));
                let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
                let lines = edit.lines().map(str::to_owned).collect();
                assert_eq!(out, NewOutput::Lines(lines), "{rows} {edit:?}");
            }
        }
    }

    #[test]
    fn narrowing_past_a_wrap_reads_only_surviving_edits() {
        let home = "\x1b[H";
        for (width, limit, extra, start, edit, expected) in [
            (516, 210, 516, home, "2;515H", "aa"),
            (516, 210, 516, "", "2;515H", "aa"),
            (516, 600, 516, "", "2;515H", "aa"),
            (516, 600, 516 * 202, "\x1b[2H", "3;515H", "aa"),
            (402, 405, 402, home, "399G", "aa"),
            (190, 205, 380, "\x1b[2H", "187G", "aa"),
            (516, 210, 2, home, "515G", "aa"),
            (516, 210, 2, home, "515G\x1b[K", "aa"),
            (
                516,
                210,
                0,
                home,
                "503G\x1b[Kabcdefghijkl",
                "ab\ncd\nef\ngh\nij\nkl\naa",
            ),
            (1098, 1000, 1104, home, "2;1001H", "aa"),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 3);
            term.grid_mut().update_history(limit);
            parser.advance(
                &mut term,
                (" c".repeat(width / 2) + &" b".repeat(extra / 2) + start).as_bytes(),
            );
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{edit}aa\r\n").as_bytes());
            term.resize(TermSize::new(2, 3));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let lines = expected.lines().map(str::to_owned).collect();
            assert_eq!(
                out,
                NewOutput::Lines(lines),
                "{width} {limit} {start:?} {edit:?}"
            );
        }
    }

    #[test]
    fn narrowing_keeps_an_edit_seen_before_the_line_break() {
        let (mut term, mut parser, mut history) = output_reader(800, 3);
        parser.advance(&mut term, ("x".repeat(800) + "yz\x1b[H").as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[3Gaa\r");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b"\n");
        term.resize(TermSize::new(2, 3));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Lines(vec!["aa".into()]));
    }

    #[test]
    fn widening_keeps_edits_at_both_ends_of_a_long_wide_wrap() {
        for (prefix, wraps, last, expected) in [
            (201, 200, "x", "X\nx"),
            (201, 200, "", "X"),
            (200, 200, "", "X"),
            (200, 399, "x", "X\nx"),
        ] {
            let height = wraps + 1;
            let text = "aaa".repeat(prefix) + &"a界".repeat(wraps) + "z\x1b[H";
            let (mut term, mut parser, mut history) = output_reader(3, height);
            parser.advance(&mut term, text.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("X\x1b[{height}H{last}\r\n").as_bytes());
            term.resize(TermSize::new(4, height));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let lines = expected.lines().map(str::to_owned).collect();
            assert_eq!(out, NewOutput::Lines(lines), "{prefix} {wraps} {last:?}");
        }
    }

    #[test]
    fn narrowing_across_a_cold_history_cut_keeps_the_edit_aligned() {
        let (mut term, mut parser, mut history) = output_reader(4, 6);
        term.grid_mut().update_history(403);
        let text = "p\r\n".repeat(100) + &"a".repeat(400) + &"x".repeat(20) + "\x1b[2H";
        parser.advance(&mut term, text.as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        let edit = format!("z\x1b[6;4H\r\n{}\x1b[H", "q\r\n".repeat(203));
        parser.advance(&mut term, edit.as_bytes());
        term.resize(TermSize::new(2, 6));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        let mut lines = vec!["q".into(); 199];
        lines[0] = "z".into();
        assert_eq!(out, NewOutput::Lines(lines));
    }

    #[test]
    fn a_clipped_burst_does_not_count_the_gap_before_it() {
        let (mut term, mut parser, mut history) = output_reader(1098, 2);
        term.grid_mut().update_history(500);
        parser.advance(&mut term, (" b".repeat(549) + "\x1b[H").as_bytes());
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"\x1b[637G");
        parser.advance(&mut term, &b"zz".repeat(231));
        parser.advance(&mut term, b"\r\n");
        term.resize(TermSize::new(2, 2));
        let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(out, NewOutput::Many(231));
    }

    #[test]
    fn an_evicted_prefix_stays_aligned_beyond_the_saved_rows() {
        let line = |space: &str, count| "a".repeat(96) + space + &"b".repeat(count);
        for (limit, width, text, edit, after, expected) in [
            (201, 500, line("", 404), "97G", 2, &["aa"][..]),
            (1000, 1602, "b".into(), "1601G", 2, &["aa"]),
            (
                1000,
                1602,
                " b".repeat(801),
                "11G\x1b[K\x1b[1601G",
                2,
                &["aa"],
            ),
            (202, 502, line("", 406), "97G", 2, &["aa"]),
            (500, 1098, line("", 1002), "1097G", 2, &["aa"]),
            (500, 1098, line(" ", 1001), "1097G", 2, &["aa"]),
            (201, 500, line(" ", 403), "499G", 2, &["aa"]),
            (500, 1098, line("", 1002), "1097G\x1b[2X", 2, &["aa"]),
            (800, 1702, "界".repeat(850) + "bb", "1701G", 3, &["aa"]),
            (
                500,
                1098,
                line("", 1002),
                "97Gzz\x1b[1097G",
                2,
                &["zz", "aa"],
            ),
        ] {
            let (mut term, mut parser, mut history) = output_reader(width, 2);
            term.grid_mut().update_history(limit);
            parser.advance(&mut term, (text + "\x1b[H").as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, format!("\x1b[{edit}aa\r\n").as_bytes());
            term.resize(TermSize::new(after, 2));
            let (_, out) = history.read(term.output_snapshot(), Some(seen), None);
            let lines = expected.iter().map(|&s| s.to_owned()).collect();
            assert_eq!(out, NewOutput::Lines(lines), "{limit} {edit:?}");
        }
    }

    #[test]
    fn reflow_does_not_bind_evicted_text_to_a_surviving_row() {
        let long = "alpha\r\nbravo\r\n12345678901234567890\r\ncharlie\x1b[2;1H";
        let top = "1234567890\r\nbravo\r\ncharlie\r\ndelta\x1b[H";
        let moved = "1234567890\r\nalpha\r\nbravo\r\ncharlie\x1b[H";
        for (width, initial, movement, after, finish, want) in [
            (40, "foo\r", "\x1b[Sfoo ready\r\n", 41, "", "foo ready"),
            (20, long, "\x1b[H", 4, "\rbrav\r\n", "brav"),
            (10, top, "", 8, "\rbravo\r\n", "bravo"),
            (10, top, "", 8, "\x1b[1;3Hready\r\n", "ready"),
            (10, moved, "\x1b[4;1H", 5, "\x1b[H\rbravo\r\n", "bravo"),
        ] {
            let config = Config {
                scrolling_history: 0,
                ..Config::default()
            };
            let mut term = Term::new(config, &TermSize::new(width, 4), VoidListener);
            let mut parser: Processor = Processor::new();
            let mut history = OutputHistory::default();
            parser.advance(&mut term, initial.as_bytes());
            let (seen, _) = history.read(term.output_snapshot(), None, None);
            parser.advance(&mut term, movement.as_bytes());
            term.resize(TermSize::new(after, 4));
            parser.advance(&mut term, finish.as_bytes());
            let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
            assert_eq!(output, NewOutput::Lines(vec![want.into()]));
        }
    }

    #[test]
    fn a_second_resize_keeps_only_the_surviving_prefix() {
        let config = Config {
            scrolling_history: 0,
            ..Config::default()
        };
        let mut term = Term::new(config, &TermSize::new(10, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        let mut history = OutputHistory::default();
        parser.advance(&mut term, b"1234567890\r\nbravo");
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        term.resize(TermSize::new(4, 4));
        term.resize(TermSize::new(10, 4));
        parser.advance(&mut term, b"\x1b[1;7H");
        let (seen, _) = history.read(term.output_snapshot(), Some(seen), None);
        parser.advance(&mut term, b" yes\r\n");
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["yes".into()]));
    }

    #[test]
    fn reflow_keeps_the_reader_on_a_row_pushed_into_history() {
        let (mut term, mut parser, mut history) = output_reader(20, 4);
        parser.advance(
            &mut term,
            b"alpha\r\nbravo\r\n12345678901234567890\r\ncharlie\x1b[H",
        );
        let (seen, _) = history.read(term.output_snapshot(), None, None);
        parser.advance(&mut term, b"ready");
        term.resize(TermSize::new(4, 4));
        let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
        assert_eq!(output, NewOutput::Lines(vec!["read".into(), "y".into()]));
    }

    #[test]
    fn reflow_keeps_the_unread_part_of_a_line() {
        for (before, via, after, focused, tail, expected) in [
            (20, 10, 8, false, " end\r\n", "end"),
            (8, 10, 20, true, " end\r\n", "line end"),
            (8, 10, 20, true, "\rtext changed\r\n", "text changed"),
            (8, 10, 20, false, "\x1b[4Dxxxx\r\n", "xxxx"),
            (8, 20, 8, true, " end\r\n", "line end"),
            (8, 20, 8, false, " end\r\n", "end"),
        ] {
            for refresh in [false, true] {
                let (mut term, mut parser, mut history) = output_reader(before, 4);
                let (start, _) = history.read(term.output_snapshot(), None, None);
                parser.advance(&mut term, b"readableline");
                let (mut seen, _) =
                    history.read(term.output_snapshot(), focused.then_some(start), None);
                term.resize(TermSize::new(via, 4));
                term.resize(TermSize::new(after, 4));
                if refresh {
                    let (now, output) = history.read(term.output_snapshot(), Some(seen), None);
                    assert_eq!(output, NewOutput::Lines(vec![]));
                    seen = now;
                    term.resize(TermSize::new(16, 4));
                }
                parser.advance(&mut term, tail.as_bytes());
                let (_, output) = history.read(term.output_snapshot(), Some(seen), None);
                assert_eq!(output, NewOutput::Lines(vec![expected.into()]));
            }
        }
    }

    #[test]
    fn bounded_rows_stop_retaining_combining_text_at_the_byte_cap() {
        let mut grid: Grid<Cell> = Grid::new(200, 80, 0);
        for row in 0..200 {
            for column in 0..80 {
                let cell = &mut grid[Point::new(Line(row), Column(column))];
                cell.c = 'e';
                for _ in 0..30 {
                    cell.push_zerowidth('\u{301}');
                }
            }
        }
        let (output, truncated) = rows_text_bounded(&grid, 0, 200, 1024);
        assert!(truncated);
        assert!(output.len() <= 1024);
        assert!(
            output.capacity() <= 1024,
            "capture must not retain a full snapshot"
        );
        let mut first_row = String::new();
        append_row_text(&grid, 0, 80, &mut first_row);
        assert!(first_row.starts_with(&output));
        assert!(output.len() >= 1022);
    }

    #[test]
    fn bounded_rows_preserve_trimming_spacers_and_requested_range() {
        let mut grid: Grid<Cell> = Grid::new(3, 8, 0);
        grid[Point::new(Line(0), Column(0))].c = 'X';
        let cell = &mut grid[Point::new(Line(1), Column(0))];
        cell.c = '\u{754c}';
        cell.flags.insert(Flags::WIDE_CHAR);
        cell.push_zerowidth('\u{301}');
        grid[Point::new(Line(1), Column(1))]
            .flags
            .insert(Flags::WIDE_CHAR_SPACER);
        grid[Point::new(Line(1), Column(2))].c = 'y';
        assert_eq!(
            rows_text_bounded(&grid, 1, 3, 7),
            ("\u{754c}\u{301}y\n".into(), false)
        );
        assert_eq!(
            rows_text_bounded(&grid, 1, 2, 6),
            ("\u{754c}\u{301}y".into(), false)
        );
        assert_eq!(rows_text_bounded(&grid, 1, 2, 4), ("\u{754c}".into(), true));
    }

    /// A row the cap cuts after blanks inside it comes back right-trimmed,
    /// like a row that fits.
    #[test]
    fn bounded_rows_trim_a_row_the_cap_cuts_after_blanks() {
        let mut grid: Grid<Cell> = Grid::new(1, 8, 0);
        for (column, ch) in "ab   c  ".chars().enumerate() {
            grid[Point::new(Line(0), Column(column))].c = ch;
        }
        // "ab" and three blanks fill the cap, and 'c' does not fit.
        assert_eq!(rows_text_bounded(&grid, 0, 1, 5), ("ab".into(), true));
        // One blank fits, the next one does not, and then 'c' is cut.
        assert_eq!(rows_text_bounded(&grid, 0, 1, 3), ("ab".into(), true));
    }

    /// Only text is omitted: a cap reached at the end of a row, with nothing
    /// but blanks and empty rows after it, leaves nothing out.
    #[test]
    fn bounded_rows_omit_nothing_when_only_blanks_follow_the_cap() {
        let mut grid: Grid<Cell> = Grid::new(3, 6, 0);
        grid[Point::new(Line(0), Column(0))].c = 'a';
        assert_eq!(rows_text_bounded(&grid, 0, 2, 1), ("a".into(), false));
        assert_eq!(rows_text_bounded(&grid, 0, 3, 1), ("a".into(), false));
        let empty: Grid<Cell> = Grid::new(2, 4, 0);
        assert_eq!(rows_text_bounded(&empty, 0, 2, 0), (String::new(), false));

        // No-break spaces and tabs are blanks too.
        for (column, ch) in "bb\u{a0}\u{a0}\t".chars().enumerate() {
            grid[Point::new(Line(1), Column(column))].c = ch;
        }
        assert_eq!(rows_text_bounded(&grid, 0, 3, 4), ("a\nbb".into(), false));
        // Text after the blanks is still omitted.
        grid[Point::new(Line(2), Column(3))].c = 'z';
        assert_eq!(rows_text_bounded(&grid, 0, 3, 4), ("a\nbb".into(), true));
        // So is a combining mark, which a right-trim keeps.
        grid[Point::new(Line(2), Column(3))].c = ' ';
        grid[Point::new(Line(2), Column(3))].push_zerowidth('\u{301}');
        assert_eq!(rows_text_bounded(&grid, 0, 3, 4), ("a\nbb".into(), true));

        // A wide glyph fills the cap; its spacer is not text.
        let mut wide: Grid<Cell> = Grid::new(2, 4, 0);
        wide[Point::new(Line(0), Column(0))].c = 'a';
        let cell = &mut wide[Point::new(Line(0), Column(1))];
        cell.c = '\u{4e16}';
        cell.flags.insert(Flags::WIDE_CHAR);
        wide[Point::new(Line(0), Column(2))]
            .flags
            .insert(Flags::WIDE_CHAR_SPACER);
        for (column, ch) in "\u{a0}\t\t".chars().enumerate() {
            wide[Point::new(Line(1), Column(column))].c = ch;
        }
        assert_eq!(
            rows_text_bounded(&wide, 0, 2, 4),
            ("a\u{4e16}".into(), false)
        );
    }

    /// A logical line joins rows only across soft wraps, only while the next
    /// row is the grid line below, and never more than `MAX_LOGICAL_ROWS`.
    #[test]
    fn logical_lines_join_soft_wraps_within_bounds() {
        let rows = MAX_LOGICAL_ROWS + 4;
        let mut grid: Grid<Cell> = Grid::new(rows, 2, 0);
        for line in 0..rows {
            grid[Point::new(Line(line as i32), Column(0))].c = 'a';
            grid[Point::new(Line(line as i32), Column(1))].c = 'b';
            grid[Point::new(Line(line as i32), Column(1))]
                .flags
                .insert(Flags::WRAPLINE);
        }
        let lines: Vec<i32> = (0..rows as i32).collect();
        let (mut text, mut pos) = (String::new(), Vec::new());
        let read = logical_line_into(&grid, &lines, 0, 2, &mut text, &mut pos);
        assert_eq!(read.next, MAX_LOGICAL_ROWS, "bounded");
        assert_eq!(text.len(), MAX_LOGICAL_ROWS * 2);
        assert_eq!(pos[2], (1, 0), "the third byte is row 1, column 0");
        // The bound cut it: it goes on below, and the next read starts mid-line.
        assert!(!read.cut_before && read.cut_after);
        let rest = logical_line_into(&grid, &lines, read.next, 2, &mut text, &mut pos);
        assert!(rest.cut_before);

        // A gap in the visible lines stops the join, as does a hard break.
        let gapped = [0, 1, 5];
        let read = logical_line_into(&grid, &gapped, 1, 2, &mut text, &mut pos);
        assert_eq!(read.next, 2);
        grid[Point::new(Line(0), Column(1))]
            .flags
            .remove(Flags::WRAPLINE);
        let read = logical_line_into(&grid, &lines, 0, 2, &mut text, &mut pos);
        assert_eq!(read.next, 1);
        assert_eq!(text, "ab");
        assert!(!read.cut_after, "a hard break ends the line");
    }

    #[test]
    fn skips_wide_char_spacers_and_maps_columns() {
        // "世界": each wide glyph sits in an even column with a literal-space
        // spacer in the odd column after it.
        let mut grid: Grid<Cell> = Grid::new(1, 4, 0);
        let mut set = |col: usize, ch: char, flag: Flags| {
            let cell = &mut grid[Point::new(Line(0), Column(col))];
            cell.c = ch;
            cell.flags.insert(flag);
        };
        set(0, '世', Flags::WIDE_CHAR);
        set(1, ' ', Flags::WIDE_CHAR_SPACER);
        set(2, '界', Flags::WIDE_CHAR);
        set(3, ' ', Flags::WIDE_CHAR_SPACER);

        let mut text = String::new();
        let mut col_of_byte = Vec::new();
        row_text_into(&grid, 0, 4, &mut text, &mut col_of_byte);
        // No spurious space — the two wide glyphs are adjacent so a search for
        // "世界" matches (the bug was reconstructing "世 界").
        assert_eq!(text, "世界");
        // Each glyph is 3 UTF-8 bytes; map back to its own column (0 and 2).
        assert_eq!(col_of_byte, vec![0, 0, 0, 2, 2, 2]);

        let mut out = String::from("> ");
        append_row_text(&grid, 0, 4, &mut out);
        assert_eq!(out, "> 世界");
    }

    #[test]
    fn preserves_combining_marks_and_maps_them_to_base_column() {
        // A decomposed "é": base 'e' in column 0 carrying the combining acute
        // accent U+0301 as a zero-width mark, then a plain 'x' in column 1.
        // Search and scrape must keep the accent rather than see a bare "ex".
        let mut grid: Grid<Cell> = Grid::new(1, 4, 0);
        {
            let base = &mut grid[Point::new(Line(0), Column(0))];
            base.c = 'e';
            base.push_zerowidth('\u{0301}'); // COMBINING ACUTE ACCENT
        }
        grid[Point::new(Line(0), Column(1))].c = 'x';

        let mut text = String::new();
        let mut col_of_byte = Vec::new();
        row_text_into(&grid, 0, 4, &mut text, &mut col_of_byte);

        // The combining mark survives, immediately after its base char.
        assert_eq!(text, "e\u{0301}x  ");
        // 'e' = 1 byte @ col 0; U+0301 = 2 bytes @ col 0 (SAME column as base);
        // 'x' = 1 byte @ col 1; then two trailing spaces @ cols 2,3.
        assert_eq!(col_of_byte, vec![0, 0, 0, 1, 2, 3]);
        // The byte offset of the combining mark maps back to the base column.
        let mark_byte = "e".len();
        assert_eq!(col_of_byte[mark_byte], 0);

        // append_row_text carries the mark too (scrape path).
        let mut out = String::new();
        append_row_text(&grid, 0, 4, &mut out);
        assert_eq!(out, "e\u{0301}x  ");
    }

    #[test]
    fn combining_mark_on_wide_glyph_maps_to_glyph_column() {
        // A wide glyph carrying a variation selector / combining mark: the mark
        // maps to the WIDE_CHAR column, and the spacer is still skipped.
        let mut grid: Grid<Cell> = Grid::new(1, 2, 0);
        {
            let base = &mut grid[Point::new(Line(0), Column(0))];
            base.c = '世';
            base.flags.insert(Flags::WIDE_CHAR);
            base.push_zerowidth('\u{0301}');
        }
        {
            let spacer = &mut grid[Point::new(Line(0), Column(1))];
            spacer.c = ' ';
            spacer.flags.insert(Flags::WIDE_CHAR_SPACER);
        }

        let mut text = String::new();
        let mut col_of_byte = Vec::new();
        row_text_into(&grid, 0, 2, &mut text, &mut col_of_byte);
        assert_eq!(text, "世\u{0301}");
        // '世' = 3 bytes @ col 0; U+0301 = 2 bytes also @ col 0; spacer skipped.
        assert_eq!(col_of_byte, vec![0, 0, 0, 0, 0]);
    }
    #[test]
    fn long_card_cells_are_spaces_in_row_scrape_and_logical_text() {
        let mut grid: Grid<Cell> = Grid::new(1, 3, 0);
        grid[Point::new(Line(0), Column(0))].c = 'a';
        grid[Point::new(Line(0), Column(2))].c = 'b';
        let marker = &mut grid[Point::new(Line(0), Column(1))];
        marker.c = kettle_vt::placeholder::PLACEHOLDER;
        for _ in 0..8 {
            marker.push_zerowidth('\u{0305}');
        }
        let mut text = String::new();
        let mut columns = Vec::new();
        row_text_into(&grid, 0, 3, &mut text, &mut columns);
        assert_eq!(text, "a b");
        assert_eq!(columns, [0, 1, 2]);
        let mut scrape = String::new();
        append_row_text(&grid, 0, 3, &mut scrape);
        assert_eq!(scrape, text);
        let mut positions = Vec::new();
        logical_line_into(&grid, &[0], 0, 3, &mut text, &mut positions);
        assert_eq!(text, "a b");
        assert_eq!(positions, [(0, 0), (0, 1), (0, 2)]);
    }

    #[test]
    fn four_mark_kitty_placeholder_keeps_text_and_full_byte_mapping() {
        let mut grid: Grid<Cell> = Grid::new(1, 1, 0);
        let cell = &mut grid[Point::new(Line(0), Column(0))];
        cell.c = kettle_vt::placeholder::PLACEHOLDER;
        for _ in 0..4 {
            cell.push_zerowidth('\u{0305}');
        }
        let expected: String = std::iter::once(kettle_vt::placeholder::PLACEHOLDER)
            .chain(std::iter::repeat_n('\u{0305}', 4))
            .collect();
        let mut text = String::new();
        let mut columns = Vec::new();
        row_text_into(&grid, 0, 1, &mut text, &mut columns);
        assert_eq!(text, expected);
        assert_eq!(columns, vec![0; expected.len()]);
    }
}
