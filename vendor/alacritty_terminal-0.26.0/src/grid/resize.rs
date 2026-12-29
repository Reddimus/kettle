//! Grid resize and reflow.

use std::cmp::{Ordering, max, min};
use std::mem;

use crate::index::{Boundary, Column, Line};
use crate::term::cell::{Flags, ResetDiscriminant};

use crate::grid::row::Row;
use crate::grid::{Dimensions, Grid, GridCell, OUTPUT_READ_ROWS, OutputChange, RowEnd};

impl<T: GridCell + Default + PartialEq> Grid<T> {
    /// Resize the grid's width and/or height.
    pub fn resize<D>(&mut self, reflow: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.resize_pulling_history(reflow, lines, columns, usize::MAX);
    }

    /// Resize as [`Grid::resize`] does, except that added lines take at most
    /// `history_pull` rows back from history. The rest are blank lines added
    /// below the screen, so the lines already on it keep their places.
    pub fn resize_pulling_history<D>(
        &mut self,
        reflow: bool,
        lines: usize,
        columns: usize,
        history_pull: usize,
    ) where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let revision = self.revision();
        self.mark_changed();
        // Resize can scroll internally; only output may enforce this budget.
        let history_limit_on_growth = self.history_limit_on_growth.take();
        // Use empty template cell for resetting cells due to resize.
        let template = mem::take(&mut self.cursor.template);

        if self.raw.is_cold() {
            self.promote_for_resize(reflow, lines, columns, history_pull);
            // Rows the screen change scrolls into history stay hot until
            // the columns are done, so the cold rows still end before them.
            self.raw.hold_hot(true);
        }

        if lines < self.lines {
            self.shrink_lines(lines);
        }
        let above_view = (self.display_offset != 0)
            .then(|| self.history_size().saturating_sub(self.display_offset));
        if lines > self.lines {
            let pulled = self.lines + min(lines - self.lines, history_pull);
            if pulled > self.lines {
                self.grow_lines(pulled);
            }
            if lines > self.lines {
                self.append_lines(lines);
            }
        }

        let before = (reflow && columns != self.columns && self.output_mark.is_some())
            .then(|| (self.cursor_row(), self.output_rows(0, &[])));
        let from_top = above_view.map_or(0, |above| self.total_lines() - above);
        let mut clamped = 0;
        let mut evicted = Vec::new();
        match self.columns.cmp(&columns) {
            Ordering::Less => self.grow_columns(reflow, columns, from_top.saturating_sub(1)),
            Ordering::Greater => {
                clamped = self.shrink_columns(reflow, columns, from_top, &mut evicted)
            }
            Ordering::Equal => (),
        }

        self.raw.hold_hot(false);
        self.settle_rows();
        self.raw.update_view(self.display_offset);

        // Restore template cell.
        self.cursor.template = template;
        self.history_limit_on_growth = history_limit_on_growth;

        if let Some((cursor, (mut before, old))) = before {
            // Reflow can push the original cursor row into history. Align the
            // logical lines there, even if the terminal cursor had to stay on screen.
            let mapped = self.cursor_row().saturating_sub(clamped as u64);
            let (after, new) = if mapped < self.history_origin - evicted.len() as u64 {
                self.marked_line.open = false;
                (Vec::new(), 0)
            } else {
                self.output_rows(clamped, &evicted)
            };
            let remap = |i: usize| after.get((i + new).checked_sub(old)?).copied();
            let boundary = |row| remap(before.binary_search(&row).ok()?);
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
            if let Some(start) = command_boundary(command.start) {
                command.start = start;
            }
            if command.open && command.end == cursor {
                command.end = mapped;
            } else if let Some(next) = command_boundary(command.end + 1) {
                command.end = next.saturating_sub(1);
            }
            self.after_break =
                boundary(self.after_break).unwrap_or(mapped.max(self.history_origin));
            // Archived prompts are skipped in the final layout. Erases, by
            // contrast, apply to the rows as they were when the erase arrived.
            for change in &mut self.output_changes {
                if let OutputChange::Archived(range) = change {
                    *range = match (boundary(range.start), boundary(range.end)) {
                        (Some(start), Some(end)) => start..end,
                        _ => 0..0,
                    };
                }
            }
            if let Some(mut mark) = self.output_mark
                && let Some(i) = containing(mark)
                && let Some(row) = remap(i)
            {
                let top = self.history_origin + self.history_size() as u64;
                // A later scroll may carry a row above the reader past it.
                // Include complete logical lines that fit the window in both layouts.
                let mut first = i;
                let mut from = row;
                while first > 0
                    && let Some(start) = remap(first - 1)
                    && row - start <= OUTPUT_READ_ROWS as u64
                    && mark - before[first - 1] <= OUTPUT_READ_ROWS as u64
                {
                    first -= 1;
                    from = start;
                }
                before.drain(..first);
                let line = Line((from as i64 - top as i64) as i32);
                let lost = self.history_origin.saturating_sub(from) as usize;
                let ends = evicted[evicted.len() - lost..]
                    .iter()
                    .copied()
                    .chain(self.row_ends(line..).map(|(_, end)| end))
                    .take(OUTPUT_READ_ROWS + (row - from) as usize)
                    .collect();
                self.output_mark = Some(row.max(self.history_origin));
                // Resize bursts can exceed the change log. When no writes
                // intervened, map the original logical lines straight through.
                if let Some(OutputChange::Reflow {
                    revision: last,
                    mark: old,
                    row: previous,
                    origin,
                    starts,
                    ..
                }) = self.output_changes.back_mut()
                    && *last == revision
                    && *origin == self.history_origin
                    && *previous == mark
                    && starts.partition_point(|start| *start <= *old) == i + 1 - first
                {
                    mark = *old;
                    before = mem::take(starts);
                    self.output_changes.pop_back();
                }
                self.record_output_change(OutputChange::Reflow {
                    revision: self.revision(),
                    mark,
                    row,
                    origin: self.history_origin,
                    starts: before,
                    columns,
                    ends,
                });
            } else {
                // The reader's line was evicted. No saved column belongs
                // to the same row number in the new layout.
                self.output_mark = Some(self.history_origin);
                self.record_output_change(OutputChange::Erased(0..u64::MAX, 0));
            }
        }
    }

    // Hard breaks stay in order relative to the cursor, including those
    // below it when a program moves back up to edit an earlier row.
    fn output_rows(&self, clamped: usize, evicted: &[RowEnd]) -> (Vec<u64>, usize) {
        let cursor = self.cursor_row().saturating_sub(clamped as u64);
        let line = self.cursor.point.line - clamped;
        let limit = OUTPUT_READ_ROWS as i32;
        let mut starts = Vec::new();
        let origin = self.history_origin - evicted.len() as u64;
        if cursor.saturating_sub(origin) <= OUTPUT_READ_ROWS as u64 {
            starts.push(origin);
        }
        for (i, end) in evicted.iter().enumerate() {
            let next = origin + i as u64 + 1;
            if !end.wraps && cursor.saturating_sub(next) < OUTPUT_READ_ROWS as u64 {
                starts.push(next);
            }
        }
        for (at, end) in self.row_ends(line - limit..line + limit) {
            if !end.wraps {
                starts.push(cursor.saturating_add_signed(i64::from(at.0 - line.0) + 1));
            }
        }
        let above = starts.partition_point(|&start| start <= cursor);
        (starts, above)
    }

    /// Promotion (design section 5.5, step 1): before a resize, move the
    /// newest cold rows back into the hot ring so a taller screen's pull can
    /// stay inside the ring with `H` rows to spare. A one-column grid, or a
    /// column change without reflow, takes all of history back.
    fn promote_for_resize(
        &mut self,
        reflow: bool,
        lines: usize,
        columns: usize,
        history_pull: usize,
    ) {
        self.raw.set_hot_max_for(lines);
        if columns > super::cold::codec::MAX_WIDTH {
            self.raw.disable_cold();
            return;
        }
        let hot_max = self.raw.hot_max().unwrap_or(0);
        let cold_rows = self.raw.cold_rows();
        if cold_rows == 0 {
            return;
        }
        let widths = columns != self.columns;
        if widths && (!reflow || columns < 2 || self.columns < 2) {
            self.raw.promote_rows(cold_rows);
            return;
        }
        let pulled = if lines > self.lines {
            min(lines - self.lines, history_pull)
        } else {
            0
        };
        if pulled == 0 {
            return;
        }
        // Rows, not lines: exactly what the pull needs past the margin.
        let need = (pulled + hot_max).saturating_sub(self.raw.hot_rows());
        if need > 0 {
            self.raw.promote_rows(need);
        }
    }

    /// Lazily recount the cold rows for a column change to `to`, adjusting
    /// the row count below the anchor. Returns the open newest line's
    /// carry cells (fewer than `to`) to start the hot pass and the cold rows
    /// at the new width.
    fn reflow_cold(&mut self, to: usize, below: &mut usize) -> (Vec<T>, usize) {
        let ring = self.raw.ring_len();
        let Some(store) = self.raw.cold_mut() else {
            return (Vec::new(), 0);
        };
        let first_below = match below.checked_sub(ring) {
            Some(rows) if rows > 0 => store.end().saturating_sub(rows as u64),
            _ => u64::MAX,
        };
        let moved = store.reflow(to, first_below);
        *below = (*below as i64 + moved.offset).max(0) as usize;
        let rows_above = usize::try_from(store.rows()).unwrap_or(usize::MAX);
        let carry = if moved.carry.is_empty() {
            Vec::new()
        } else {
            T::from_cold_cells(moved.carry).expect("only grids of cells keep cold rows")
        };
        (carry, rows_above)
    }

    /// Add lines to the visible area.
    ///
    /// Alacritty keeps the cursor at the bottom of the terminal as long as there
    /// is scrollback available. Once scrollback is exhausted, new lines are
    /// simply added to the bottom of the screen.
    fn grow_lines<D>(&mut self, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let lines_added = target - self.lines;

        // Need to resize before updating buffer.
        self.raw.grow_visible_lines(target);
        self.lines = target;

        // The new top lines come from history, so they may be compact.
        for line in (0..lines_added as i32).map(Line::from) {
            self.raw[line].make_full();
        }

        let history_size = self.history_size();
        let from_history = min(history_size, lines_added);

        // Move existing lines up for every line that couldn't be pulled from history.
        if from_history != lines_added {
            let delta = lines_added - from_history;
            let history_origin = self.history_origin;
            self.scroll_up(&(Line(0)..Line(target as i32)), delta);
            // Only newly allocated padding was discarded by this scroll.
            self.history_origin = history_origin;
        }

        // Move cursor down for every line pulled from history.
        self.saved_cursor.point.line += from_history;
        self.cursor.point.line += from_history;

        self.display_offset = self.display_offset.saturating_sub(lines_added);
        self.decrease_scroll_limit(lines_added);
    }

    /// Add blank lines below the screen. History, the display offset, the
    /// cursors and every existing line keep their places.
    fn append_lines<D>(&mut self, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let lines_added = target - self.lines;

        // Growing the visible lines reaches the added storage through the top
        // of the screen. Rotating the ring by the same count puts every row
        // back on its line and brings rows from past the oldest history row,
        // which hold nothing, in at the bottom.
        self.raw.grow_visible_lines(target);
        self.lines = target;
        self.raw.rotate(-(lines_added as isize));

        for line in (target - lines_added..target).map(|line| Line(line as i32)) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    /// Remove lines from the visible area.
    ///
    /// The behavior in Terminal.app and iTerm.app is to keep the cursor at the
    /// bottom of the screen. This is achieved by pushing history "out the top"
    /// of the terminal window.
    ///
    /// Alacritty takes the same approach.
    fn shrink_lines<D>(&mut self, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        // Scroll up to keep content inside the window.
        let required_scrolling = (self.cursor.point.line.0 as usize + 1).saturating_sub(target);
        if required_scrolling > 0 {
            self.scroll_up(&(Line(0)..Line(self.lines as i32)), required_scrolling);

            // Clamp cursors to the new viewport size.
            self.cursor.point.line = min(self.cursor.point.line, Line(target as i32 - 1));
        }

        // Clamp saved cursor, since only primary cursor is scrolled into viewport.
        self.saved_cursor.point.line = min(self.saved_cursor.point.line, Line(target as i32 - 1));

        let retained = self.lines - required_scrolling;
        if target < retained {
            self.record_erase(Line(target as i32)..Line(retained as i32), 0);
        }
        self.raw.rotate((self.lines - target) as isize);
        self.raw.shrink_visible_lines(target);
        // Drop discarded bottom rows immediately so hidden ring slots do not
        // retain their hyperlink charges or cell extras.
        self.raw.truncate();
        self.lines = target;
    }

    /// Grow number of columns in each row, reflowing if necessary.
    fn grow_columns(&mut self, reflow: bool, columns: usize, mut below: usize) {
        // Check if a row needs to be wrapped.
        let should_reflow = |row: &Row<T>| -> bool {
            let len = Column(row.len());
            reflow && len.0 > 0 && len < columns && row[len - 1].flags().contains(Flags::WRAPLINE)
        };

        self.columns = columns;
        let (carry, rows_above) = self.reflow_cold(columns, &mut below);

        let mut reversed: Vec<Row<T>> =
            Vec::with_capacity(self.raw.ring_len() + usize::from(!carry.is_empty()));
        let mut cursor_line_delta = 0;

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        // The cold pass left this row being filled.
        if !carry.is_empty() {
            let len = carry.len();
            reversed.push(Row::from_vec(carry, len));
        }

        let mut rows = self.raw.take_all();

        for (i, mut row) in rows.drain(..).enumerate().rev() {
            // Check if reflowing should be performed.
            let last_row = match reversed.last_mut() {
                Some(last_row) if should_reflow(last_row) => last_row,
                _ => {
                    reversed.push(row);
                    continue;
                }
            };

            // Remove wrap flag before appending additional cells.
            if let Some(cell) = last_row.last_mut() {
                cell.flags_mut().remove(Flags::WRAPLINE);
            }

            // Remove leading spacers when reflowing wide char to the previous line.
            let mut last_len = last_row.len();
            if last_len >= 1
                && last_row[Column(last_len - 1)]
                    .flags()
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                last_row.shrink(last_len - 1);
                last_len -= 1;
            }

            // Don't try to pull more cells from the next line than available.
            let mut num_wrapped = columns - last_len;
            let len = min(row.len(), num_wrapped);

            // Insert leading spacer when there's not enough room for reflowing wide char.
            let mut cells = if row[Column(len - 1)].flags().contains(Flags::WIDE_CHAR) {
                num_wrapped -= 1;

                let mut cells = row.front_split_off(len - 1);

                let mut spacer = T::default();
                spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);
                cells.push(spacer);

                cells
            } else {
                row.front_split_off(len)
            };

            // Add removed cells to previous row and reflow content.
            last_row.append(&mut cells);

            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;

            if i == cursor_buffer_line && reflow {
                // Resize cursor's line and reflow the cursor if necessary.
                let mut target = self.cursor.point.sub(self, Boundary::Cursor, num_wrapped);

                // Clamp to the last column, if no content was reflown with the cursor.
                if target.column.0 == 0 && row.is_clear() {
                    self.cursor.input_needs_wrap = true;
                    target = target.sub(self, Boundary::Cursor, 1);
                }
                self.cursor.point.column = target.column;

                // Get required cursor line changes. Since `num_wrapped` is smaller than `columns`
                // this will always be either `0` or `1`.
                let line_delta = self.cursor.point.line - target.line;

                if line_delta != 0 && row.is_clear() {
                    below = below.saturating_sub(1);
                    continue;
                }

                cursor_line_delta += line_delta.0 as usize;
            } else if row.is_clear() {
                if i < below {
                    below -= 1;
                }

                // Rotate cursor down if content below them was pulled from history.
                if i < cursor_buffer_line {
                    self.cursor.point.line += 1;
                }

                // Don't push line into the new buffer.
                continue;
            }

            if let Some(cell) = last_row.last_mut() {
                // Set wrap flag if next line still has cells.
                cell.flags_mut().insert(Flags::WRAPLINE);
            }

            reversed.push(row);
        }

        // Make sure we have at least the viewport filled (counting cold rows above).
        let filled = reversed.len().saturating_add(rows_above);
        if filled < self.lines {
            let delta = (self.lines - filled) as i32;
            self.cursor.point.line = max(self.cursor.point.line - delta, Line(0));
            reversed.resize_with(reversed.len() + delta as usize, || Row::new(columns));
        }

        // Pull content down to put cursor in correct position, or move cursor up if there's no
        // more lines to delete below the cursor.
        if cursor_line_delta != 0 {
            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
            let available = min(
                cursor_buffer_line,
                reversed.len().saturating_add(rows_above) - self.lines,
            );
            let overflow = cursor_line_delta.saturating_sub(available);
            // `reversed` is oldest-first, so truncation drops bottom rows.
            reversed.truncate(reversed.len() + overflow - cursor_line_delta);
            below = below.saturating_sub(cursor_line_delta - overflow);
            self.cursor.point.line = max(self.cursor.point.line - overflow, Line(0));
        }

        // Reverse iterator and fill all rows that are still too short.
        let mut new_raw = Vec::with_capacity(reversed.len());
        for mut row in reversed.drain(..).rev() {
            if row.len() < columns {
                row.grow(columns);
            }
            new_raw.push(row);
        }

        self.raw.replace_inner(new_raw);

        // Step 4.5 (design section 5.5): widening can merge hot rows until
        // fewer than `lines + H` remain; move cold rows at the new width back
        // into the hot ring.
        if let Some(hot_max) = self.raw.hot_max() {
            let need = (self.lines + hot_max).saturating_sub(self.raw.ring_len());
            if need > 0 {
                self.raw.promote_rows(need);
            }
        }

        // Clamp display offset in case lines above it got merged.
        self.display_offset = min(below.saturating_sub(self.lines - 1), self.history_size());
    }

    /// Shrink number of columns in each row, reflowing if necessary.
    fn shrink_columns(
        &mut self,
        reflow: bool,
        columns: usize,
        mut below: usize,
        evicted: &mut Vec<RowEnd>,
    ) -> usize {
        self.columns = columns;
        let (carry, _) = self.reflow_cold(columns, &mut below);

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        let mut new_raw = Vec::with_capacity(self.raw.ring_len());
        // The cold pass left these cells buffered.
        let mut buffered: Option<Vec<T>> = (!carry.is_empty()).then_some(carry);

        let mut rows = self.raw.take_all();
        // Rows wrapped at or below the cursor push it up; count them even past
        // the top of the screen, where the cursor itself is clamped.
        let cursor_line_before = self.cursor.point.line;
        let mut cursor_pushed_up = 0;
        // Rows that wrapping added to the screen. Those added in history
        // move nothing on screen.
        let mut added_on_screen = 0;
        for (i, mut row) in rows.drain(..).enumerate().rev() {
            // Append lines left over from the previous row.
            if let Some(buffered) = buffered.take() {
                // Add a column for every cell added before the cursor, if it goes beyond the new
                // width it is then later reflown.
                let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                if i == cursor_buffer_line {
                    self.cursor.point.column += buffered.len();
                }

                row.append_front(buffered);
            }

            loop {
                // A one-column row has no room for a wide character. Blank it
                // in place and drop its spacer, as Ghostty does; moving it to
                // the next row would meet it there again on every pass.
                if columns == 1 && row[Column(0)].flags().contains(Flags::WIDE_CHAR) {
                    row[Column(0)].clear_wide_char();
                    if row.len() > 1 && row[Column(1)].flags().contains(Flags::WIDE_CHAR_SPACER) {
                        let mut head = row.front_split_off(1);
                        let spacer = row.front_split_off(1);
                        if spacer[0].flags().contains(Flags::WRAPLINE) {
                            head[0].flags_mut().insert(Flags::WRAPLINE);
                        }
                        row.append_front(head);
                        let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                        // A cursor past the spacer, or on it, moves back one.
                        if i == cursor_buffer_line && self.cursor.point.column > 0 {
                            self.cursor.point.column -= 1;
                        }
                    }
                }

                // Remove all cells which require reflowing.
                let mut wrapped = match row.shrink(columns) {
                    Some(wrapped) if reflow => wrapped,
                    _ => {
                        let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                        if reflow && i == cursor_buffer_line && self.cursor.point.column > columns {
                            // If there are empty cells before the cursor, we assume it is explicit
                            // whitespace and need to wrap it like normal content.
                            Vec::new()
                        } else {
                            // Since it fits, just push the existing line without any reflow.
                            new_raw.push(row);
                            break;
                        }
                    }
                };

                // Insert spacer if a wide char would be wrapped into the last column.
                if row.len() >= columns
                    && row[Column(columns - 1)].flags().contains(Flags::WIDE_CHAR)
                {
                    let mut spacer = T::default();
                    spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);

                    let wide_char = mem::replace(&mut row[Column(columns - 1)], spacer);
                    wrapped.insert(0, wide_char);
                    // The inserted spacer also shifts the cursor past the margin.
                    let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                    if i == cursor_buffer_line && self.cursor.point.column >= columns - 1 {
                        self.cursor.point.column += 1;
                    }
                }

                // Remove wide char spacer before shrinking.
                let len = wrapped.len();
                if len > 0
                    && wrapped[len - 1]
                        .flags()
                        .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    if len == 1 {
                        row[Column(columns - 1)].flags_mut().insert(Flags::WRAPLINE);
                        new_raw.push(row);
                        break;
                    } else {
                        // Remove the leading spacer from the end of the wrapped row.
                        wrapped[len - 2].flags_mut().insert(Flags::WRAPLINE);
                        wrapped.truncate(len - 1);
                    }
                }

                new_raw.push(row);

                // Set line as wrapped if cells got removed.
                if let Some(cell) = new_raw.last_mut().and_then(|r| r.last_mut()) {
                    cell.flags_mut().insert(Flags::WRAPLINE);
                }

                if wrapped
                    .last()
                    .map(|c| c.flags().contains(Flags::WRAPLINE) && i >= 1)
                    .unwrap_or(false)
                    && wrapped.len() < columns
                {
                    // Make sure previous wrap flag doesn't linger around.
                    if let Some(cell) = wrapped.last_mut() {
                        cell.flags_mut().remove(Flags::WRAPLINE);
                    }

                    // Add removed cells to start of next row.
                    buffered = Some(wrapped);
                    break;
                } else {
                    // Reflow cursor if a line below it is deleted.
                    let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                    if (i == cursor_buffer_line && self.cursor.point.column < columns)
                        || i < cursor_buffer_line
                    {
                        self.cursor.point.line = max(self.cursor.point.line - 1, Line(0));
                        cursor_pushed_up += 1;
                    }

                    // Reflow the cursor if it is on this line beyond the width.
                    if i == cursor_buffer_line && self.cursor.point.column >= columns {
                        // Since only a single new line is created, we subtract only `columns`
                        // from the cursor instead of reflowing it completely.
                        self.cursor.point.column -= columns;
                    }

                    if i < self.lines {
                        added_on_screen += 1;
                    }

                    // Make sure new row is at least as long as new width.
                    let occ = wrapped.len();
                    if occ < columns {
                        wrapped.resize_with(columns, T::default);
                    }
                    row = Row::from_vec(wrapped, occ);

                    if i < below {
                        below += 1;
                    }
                }
            }
        }

        // Reverse iterator and use it as the new grid storage.
        let mut reversed: Vec<Row<T>> = new_raw.drain(..).rev().collect();
        let mut clamped = 0;
        // Wrapped rows are added above the cursor, which pushes the top of the
        // screen into history. Take them from blank rows below the cursor
        // first, so narrowing a pane with room to spare keeps all of its
        // content in view and moves the cursor down with it.
        if reflow {
            // The cursor's row, which may now be above the screen.
            let cursor_line = cursor_line_before.0 as isize - cursor_pushed_up;
            let below_cursor = (self.lines as isize - 1 - cursor_line).max(0) as usize;
            let blank = reversed
                .iter()
                .take(below_cursor)
                .take_while(|row| row.is_clear())
                .count();
            let room = min(added_on_screen, blank);
            clamped = (cursor_line + room as isize).min(0).unsigned_abs();
            if room > 0 {
                reversed.drain(..room);
                self.cursor.point.line = Line((cursor_line + room as isize).max(0) as i32);
                below = below.saturating_sub(room);
            }
        }
        // Reflow can produce more rows than the history holds — narrowing wraps
        // long lines into several. The excess dropped here is the oldest end of
        // the document, so the origin has to move with it or surviving anchors
        // alias content that replaced what they referred to.
        // Cold rows are the oldest, so they go first.
        let cold = self.raw.cold_rows_u64();
        let limit = (self.max_scroll_limit + self.lines) as u64;
        let excess = cold
            .saturating_add(reversed.len() as u64)
            .saturating_sub(limit);
        let from_cold = self
            .raw
            .cold_mut()
            .map_or(0, |store| store.evict_front(excess));
        let from_hot = usize::try_from(excess - from_cold).unwrap_or(reversed.len());
        let keep = reversed.len().saturating_sub(from_hot);
        if reflow && self.output_mark.is_some() {
            // A narrowed row can straddle the eviction boundary. Keep its
            // wrap positions until the reader has been mapped into the new grid.
            evicted.extend(
                reversed[keep..]
                    .iter()
                    .take(OUTPUT_READ_ROWS)
                    .rev()
                    .map(|row| RowEnd::of(row, Column(columns - 1))),
            );
        }
        reversed.truncate(keep);
        self.forget_oldest_rows(excess);
        self.raw.replace_inner(reversed);

        // Clamp display offset in case some lines went off.
        self.display_offset = min(below.saturating_sub(self.lines), self.history_size());

        // Reflow the primary cursor, or clamp it if reflow is disabled.
        if !reflow {
            self.cursor.point.column = min(self.cursor.point.column, Column(columns - 1));
        } else if self.cursor.point.column == columns
            && !self[self.cursor.point.line][Column(columns - 1)]
                .flags()
                .contains(Flags::WRAPLINE)
        {
            self.cursor.input_needs_wrap = true;
            self.cursor.point.column -= 1;
        } else {
            self.cursor.point = self.cursor.point.grid_clamp(self, Boundary::Cursor);
        }

        // Clamp the saved cursor to the grid.
        self.saved_cursor.point.column = min(self.saved_cursor.point.column, Column(columns - 1));
        clamped
    }
}
