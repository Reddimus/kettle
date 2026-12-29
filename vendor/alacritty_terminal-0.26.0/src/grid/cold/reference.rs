//! The grid's reflow loop for a run of history rows, ported verbatim from
//! `grid/resize.rs` (`grow_columns` and `shrink_columns`, without the
//! cursor, the view and the screen). Irregular lines are rewrapped with it,
//! a run that reaches the open newest line hands the hot pass its carry
//! ([`reflow_ref_open`]), and the tests check [`super::rewrap`] and it
//! against the grid itself.

use std::cmp::min;
use std::mem;

use crate::grid::{GridCell, Row};
use crate::index::Column;
use crate::term::cell::{Cell, Flags};

/// Per original row of a run, oldest first, how a column change moves the
/// rows below the anchor: `+n` for the rows a narrowing adds while
/// processing it, `-1` when a widening drops it. [`super::rewrap`] sums the
/// same rule without a list ([`super::rewrap::offset_delta`]).
pub type Attribution = Vec<i32>;

/// Reflow `rows` (oldest first, `from` columns wide) to `to` columns, as
/// the grid's resize would reflow them in history. Returns the new rows and
/// their [`Attribution`].
///
/// The run should end with a complete line. If its last row still wraps, a
/// narrowing keeps the cells it would carry into the next row as one more
/// row of their own; [`reflow_ref_open`] hands them back instead.
pub fn reflow_ref(rows: Vec<Row<Cell>>, from: usize, to: usize) -> (Vec<Row<Cell>>, Attribution) {
    let (rows, attribution, _, _) = reflow(rows, from, to, false, None);
    (rows, attribution)
}

/// [`reflow_ref`] for a run whose last line goes on in the hot rows (an
/// irregular run that reaches the open newest line). Also returns the
/// loop's state where the run ends, which the hot pass starts from: the
/// cells `buffered` when narrowing, or when widening the last row if it
/// wraps and is short (the row being filled, which the next row is pulled
/// into). Either is shorter than one row.
pub fn reflow_ref_open(
    rows: Vec<Row<Cell>>,
    from: usize,
    to: usize,
) -> (Vec<Row<Cell>>, Attribution, Vec<Cell>) {
    let (rows, attribution, carry, _) = reflow(rows, from, to, true, None);
    (rows, attribution, carry)
}

// The reader can move into the preceding row even when both rows survive.
pub(super) fn reflow(
    rows: Vec<Row<Cell>>,
    from: usize,
    to: usize,
    open: bool,
    reader: Option<u64>,
) -> (Vec<Row<Cell>>, Attribution, Vec<Cell>, Option<usize>) {
    match to.cmp(&from) {
        std::cmp::Ordering::Greater => grow(rows, to, open, reader),
        std::cmp::Ordering::Less => shrink(rows, to, open, reader),
        std::cmp::Ordering::Equal => {
            let n = rows.len();
            (rows, vec![0; n], Vec::new(), None)
        }
    }
}

fn lead_spacer() -> Cell {
    let mut cell = Cell::default();
    cell.flags.insert(Flags::LEADING_WIDE_CHAR_SPACER);
    cell
}

fn grow(
    rows: Vec<Row<Cell>>,
    columns: usize,
    open: bool,
    reader: Option<u64>,
) -> (Vec<Row<Cell>>, Attribution, Vec<Cell>, Option<usize>) {
    let should_reflow = |row: &Row<Cell>| -> bool {
        let len = row.len();
        len > 0 && len < columns && row[Column(len - 1)].flags.contains(Flags::WRAPLINE)
    };
    let mut attribution = vec![0; rows.len()];
    let mut column = None;
    let mut out: Vec<Row<Cell>> = Vec::with_capacity(rows.len());
    for (j, mut row) in rows.into_iter().enumerate() {
        let last_row = match out.last_mut() {
            Some(last_row) if should_reflow(last_row) => last_row,
            _ => {
                out.push(row);
                continue;
            }
        };

        // Remove wrap flag before appending additional cells.
        if let Some(cell) = last_row.last_mut() {
            cell.flags.remove(Flags::WRAPLINE);
        }

        // Remove leading spacers when reflowing wide char to the previous line.
        let mut last_len = last_row.len();
        if last_len >= 1
            && last_row[Column(last_len - 1)]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        {
            last_row.shrink(last_len - 1);
            last_len -= 1;
        }

        // Don't try to pull more cells from the next line than available.
        let num_wrapped = columns - last_len;
        let len = min(row.len(), num_wrapped);

        // Insert leading spacer when there's not enough room for reflowing wide char.
        let mut cells = if row[Column(len - 1)].flags.contains(Flags::WIDE_CHAR) {
            let mut cells = row.front_split_off(len - 1);
            cells.push(lead_spacer());
            cells
        } else {
            row.front_split_off(len)
        };

        // Add removed cells to previous row and reflow content.
        if reader == Some(j as u64) && !cells[0].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            column = Some(last_len);
        }
        last_row.append(&mut cells);

        if row.is_clear() {
            // The row is gone; the view moves down with it.
            attribution[j] = -1;
            continue;
        }

        // Set wrap flag if next line still has cells.
        if let Some(cell) = last_row.last_mut() {
            cell.flags.insert(Flags::WRAPLINE);
        }

        out.push(row);
    }
    // An open run ends with the row being filled, if it is short and wraps.
    let mut carry = Vec::new();
    if open && out.last().is_some_and(should_reflow) {
        carry = out
            .pop()
            .map(|row| row.into_iter().cloned().collect())
            .unwrap_or_default();
    }
    for row in &mut out {
        if row.len() < columns {
            row.grow(columns);
        }
    }
    (out, attribution, carry, column)
}

fn shrink(
    rows: Vec<Row<Cell>>,
    columns: usize,
    open: bool,
    reader: Option<u64>,
) -> (Vec<Row<Cell>>, Attribution, Vec<Cell>, Option<usize>) {
    let mut attribution = vec![0; rows.len()];
    let mut column = None;
    let mut out: Vec<Row<Cell>> = Vec::with_capacity(rows.len());
    let mut buffered: Option<Vec<Cell>> = None;
    for (j, mut row) in rows.into_iter().enumerate() {
        // Append lines left over from the previous row.
        if let Some(buffered) = buffered.take() {
            if reader == Some(j as u64) {
                column = Some(buffered.len());
            }
            row.append_front(buffered);
        }

        loop {
            // A one-column row has no room for a wide character. Blank it
            // in place and drop its spacer.
            if columns == 1 && row[Column(0)].flags.contains(Flags::WIDE_CHAR) {
                row[Column(0)].clear_wide_char();
                if row.len() > 1 && row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER) {
                    let mut head = row.front_split_off(1);
                    let spacer = row.front_split_off(1);
                    if spacer[0].flags.contains(Flags::WRAPLINE) {
                        head[0].flags.insert(Flags::WRAPLINE);
                    }
                    row.append_front(head);
                }
            }

            // Remove all cells which require reflowing.
            let mut wrapped = match row.shrink(columns) {
                Some(wrapped) => wrapped,
                None => {
                    out.push(row);
                    break;
                }
            };

            // Insert spacer if a wide char would be wrapped into the last column.
            if row.len() >= columns && row[Column(columns - 1)].flags.contains(Flags::WIDE_CHAR) {
                let wide = mem::replace(&mut row[Column(columns - 1)], lead_spacer());
                wrapped.insert(0, wide);
            }

            // Remove wide char spacer before shrinking.
            let len = wrapped.len();
            if len > 0
                && wrapped[len - 1]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                if len == 1 {
                    row[Column(columns - 1)].flags.insert(Flags::WRAPLINE);
                    out.push(row);
                    break;
                } else {
                    // Remove the leading spacer from the end of the wrapped row.
                    wrapped[len - 2].flags.insert(Flags::WRAPLINE);
                    wrapped.truncate(len - 1);
                }
            }

            out.push(row);

            // Set line as wrapped if cells got removed.
            if let Some(cell) = out.last_mut().and_then(|r| r.last_mut()) {
                cell.flags.insert(Flags::WRAPLINE);
            }

            if wrapped
                .last()
                .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
                && wrapped.len() < columns
            {
                // Make sure previous wrap flag doesn't linger around.
                if let Some(cell) = wrapped.last_mut() {
                    cell.flags.remove(Flags::WRAPLINE);
                }

                // Add removed cells to start of next row.
                buffered = Some(wrapped);
                break;
            }

            // A new row, which moves the rows below it up the view.
            attribution[j] += 1;
            let occ = wrapped.len();
            if occ < columns {
                wrapped.resize_with(columns, Cell::default);
            }
            row = Row::from_vec(wrapped, occ);
        }
    }
    if open {
        return (out, attribution, buffered.unwrap_or_default(), column);
    }
    if let Some(cells) = buffered {
        // The run ended inside a line: keep what it carried as a row.
        let occ = cells.len();
        let mut cells = cells;
        cells.resize_with(columns.max(occ), Cell::default);
        out.push(Row::from_vec(cells, occ));
    }
    (out, attribution, Vec::new(), column)
}
