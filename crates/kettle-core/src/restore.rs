//! Bounded display-only snapshots of primary-screen text. No PTY input is replayed.

use std::fmt::Write as _;
use std::ops::ControlFlow;

use crate::{AnsiColor, Column, Dimensions, Flags, Line};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::Term;

pub const MAX_RESTORE_LINES: usize = 10_000;
pub const MAX_RESTORE_LINE_BYTES: usize = 16 * 1024;
/// SGR text, soft-wrap state, (UTF-8 end offset, grapheme mode) per cell, and
/// the runs of cells DECSCA protects, as `[start, end)` indexes into those
/// cells. Boundaries prevent a new terminal's mode from changing saved cell
/// widths.
pub type RestoreRow = (String, bool, Vec<(usize, bool)>, Vec<(usize, usize)>);

/// The document row (see `Grid::history_origin`) of the oldest row the primary
/// grid still holds. Rows only ever leave from this end: scrolled out of
/// bounded history, cleared with the scrollback (`CSI 3 J`) or reset (`RIS`).
pub fn primary_first_row<T: EventListener>(term: &Term<T>) -> u64 {
    term.primary_grid().history_origin()
}

/// The document row just past the bottom of the primary screen: every row the
/// primary grid holds now comes before it, and every row added later comes at
/// or after it.
pub fn primary_end_row<T: EventListener>(term: &Term<T>) -> u64 {
    let grid = term.primary_grid();
    grid.history_origin() + grid.history_size() as u64 + grid.screen_lines() as u64
}

/// A row boundary from [`primary_end_row`], read before a column change.
/// Reflow rewraps rows, so the document rows after it are other rows; see
/// [`reflowed_boundary`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReflowBoundary {
    /// Every row before the boundary has left the grid. Rows only leave from
    /// the top, so the number stays below the grid's first row.
    Gone(u64),
    /// The boundary is this many whole lines above the line the cursor is
    /// on. Reflow keeps every line above the cursor's in order and splits or
    /// joins only within a line, so it is there again afterwards.
    LinesAboveCursor(usize),
    /// The boundary reaches the cursor's line: everything stays before it.
    All,
}

/// Where `end` stands among the primary grid's lines before a reflow. A
/// boundary inside a soft-wrapped line moves to that line's end.
pub(crate) fn boundary_before_reflow<T: EventListener>(term: &Term<T>, end: u64) -> ReflowBoundary {
    let grid = term.primary_grid();
    let origin = grid.history_origin();
    if end <= origin {
        return ReflowBoundary::Gone(end);
    }
    let top = grid.topmost_line().0;
    let wraps = |line: i32| grid.row_end(Line(line)).wraps;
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
    ReflowBoundary::LinesAboveCursor(
        grid.row_ends(Line(line)..Line(cursor_line))
            .filter(|(_, end)| !end.wraps)
            .count(),
    )
}

/// The document row `before` stands for after the reflow, in the reflowed
/// grid's numbering. A boundary whose lines left the top while the grid
/// rewrapped excludes nothing.
pub(crate) fn reflowed_boundary<T: EventListener>(term: &Term<T>, before: ReflowBoundary) -> u64 {
    let lines = match before {
        ReflowBoundary::Gone(end) => return end,
        ReflowBoundary::All => return primary_end_row(term),
        ReflowBoundary::LinesAboveCursor(lines) => lines,
    };
    let grid = term.primary_grid();
    let top = grid.topmost_line().0;
    let wraps = |line: i32| grid.row_end(Line(line)).wraps;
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

/// Generate SGR from cell state, never from raw output. OSC, DCS, links, cursor
/// movement and device requests cannot cross this boundary. Budget includes JSON
/// string escaping so the persistence envelope can enforce a total file cap.
pub fn snapshot<T: EventListener>(
    term: &Term<T>,
    limit: usize,
    budget: &mut usize,
) -> Vec<RestoreRow> {
    snapshot_from(term, limit, 0, budget)
}

/// [`snapshot`], leaving out every row before document row `first` (see
/// [`primary_end_row`]): rows a remote session wrote before it ended.
pub fn snapshot_from<T: EventListener>(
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
    while end > grid.cursor.point.line.0 + 1 && grid.row_is_clear(Line(end - 1)) {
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
    // Rows are read newest first. The style of a wide character that starts
    // a row is kept for the row read after it, the one above.
    let mut wide_below: Option<CellStyle> = None;
    let _ = grid.visit_rows_rev(Line(start)..Line(end), |_, row| {
        let first = &row[Column(0)];
        let next = std::mem::replace(
            &mut wide_below,
            first
                .flags
                .contains(Flags::WIDE_CHAR)
                .then(|| cell_style(first)),
        );
        let mut line = String::new();
        let mut cells = Vec::new();
        let mut protected: Vec<(usize, usize)> = Vec::new();
        let mut previous = None;
        let mut wrapped = row[grid.last_column()].flags.contains(Flags::WRAPLINE);
        // A wrap's cell is never empty, so a wrapped row is written to its end.
        'cells: for col in 0..row.occupied().0 {
            let cell = &row[Column(col)];
            // Replay writes a wide character's second half, and the blank
            // before one that did not fit, from the character itself. That
            // blank comes from the next row only when that row still starts
            // with the character, in the same style; any other is saved as
            // the blank it shows, so the next row keeps its columns. The
            // blank's protection does not count: replay's wrap gives it the
            // character's, which a protected character's input does too,
            // where saving it as text would add a space to the line.
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || (cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                    && next.is_some_and(|style| style == cell_style(cell)))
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
            return ControlFlow::Break(());
        }
        *budget -= cost;
        rows.push((line, wrapped, cells, protected));
        ControlFlow::Continue(())
    });
    rows.reverse();
    rows
}

/// How many digits `n` takes in JSON.
fn json_digits(n: usize) -> usize {
    n.checked_ilog10().map_or(1, |digits| digits as usize + 1)
}

/// What a cell's saved SGR records: colours and every SGR text attribute.
type CellStyle = (AnsiColor, AnsiColor, Option<AnsiColor>, Flags);

/// See [`CellStyle`]. `PROTECTED` is DECSCA, not SGR: the row saves it as
/// runs of cells. Links never cross the boundary.
fn cell_style(cell: &alacritty_terminal::term::cell::Cell) -> CellStyle {
    (
        cell.fg,
        cell.bg,
        cell.underline_color(),
        cell.flags
            & (Flags::BOLD
                | Flags::DIM
                | Flags::ITALIC
                | Flags::ALL_UNDERLINES
                | Flags::BLINK
                | Flags::INVERSE
                | Flags::HIDDEN
                | Flags::STRIKEOUT
                | Flags::OVERLINE),
    )
}

fn color(out: &mut String, color: AnsiColor, base: usize) {
    match color {
        AnsiColor::Spec(rgb) => {
            let _ = write!(out, ";{base};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
        AnsiColor::Indexed(index) => {
            let _ = write!(out, ";{base};5;{index}");
        }
        AnsiColor::Named(named) if (named as usize) < 16 => {
            let n = named as usize;
            if base == 58 {
                let _ = write!(out, ";58;5;{n}");
                return;
            }
            let code = if n < 8 {
                base - 8 + n
            } else {
                base + 52 + n - 8
            };
            let _ = write!(out, ";{code}");
        }
        _ => {}
    }
}

/// Only printable UTF-8 and bounded, numeric SGR are accepted from disk.
/// No controls, line breaks, OSC hyperlinks, queries or other escape forms.
pub fn valid_line(line: &str) -> bool {
    if line.len() > MAX_RESTORE_LINE_BYTES {
        return false;
    }
    let mut rest = line;
    while let Some(pos) = rest.find('\x1b') {
        if rest[..pos].chars().any(char::is_control) {
            return false;
        }
        let Some(sgr) = rest[pos..].strip_prefix("\x1b[") else {
            return false;
        };
        let Some(end) = sgr.find('m') else {
            return false;
        };
        if end > 128
            || !sgr[..end]
                .bytes()
                .all(|c| c.is_ascii_digit() || c == b';' || c == b':')
        {
            return false;
        }
        rest = &sgr[end + 1..];
    }
    !rest.chars().any(char::is_control)
}

/// Validate cell boundaries and protected runs before slicing or generating
/// trusted mode changes.
pub fn valid_row(row: &RestoreRow) -> bool {
    let (text, _, cells, protected) = row;
    if !valid_line(text) || cells.len() > text.len() {
        return false;
    }
    // Each run holds at least one cell, follows the one before and stays
    // within the row's cells.
    let mut next = 0;
    for &(first, end) in protected {
        if first < next || first >= end || end > cells.len() {
            return false;
        }
        next = end;
    }
    let mut start = 0;
    for &(end, _) in cells {
        if end <= start
            || end > text.len()
            || !text.is_char_boundary(end)
            || !valid_line(&text[start..end])
        {
            return false;
        }
        start = end;
    }
    valid_line(&text[start..])
}

fn dimmed(output: &mut String, line: &str) {
    output.push_str("\x1b[2m");
    let mut rest = line;
    while let Some(start) = rest.find('\x1b') {
        output.push_str(&rest[..start]);
        let sgr = &rest[start..];
        let end = sgr.find('m').expect("validated SGR") + 1;
        output.push_str(&sgr[..end]);
        output.push_str("\x1b[2m");
        rest = &sgr[end..];
    }
    output.push_str(rest);
}

/// Whether a validated line prints anything besides its SGR.
fn prints(line: &str) -> bool {
    let mut rest = line;
    while let Some(start) = rest.find('\x1b') {
        if start > 0 {
            return true;
        }
        let end = rest.find('m').expect("validated SGR") + 1;
        rest = &rest[end..];
    }
    !rest.is_empty()
}

/// Generate display-only parser input for a terminal `columns` wide. Cell
/// mode changes are generated from validated metadata, never accepted as
/// escape sequences from disk. Restore the new shell's configured mode and
/// attributes after seeding old cells.
pub fn replay(
    lines: &[RestoreRow],
    divider: &str,
    columns: usize,
    grapheme_clustering: bool,
) -> Option<String> {
    if lines.is_empty() || lines.len() > MAX_RESTORE_LINES || !lines.iter().all(valid_row) {
        return None;
    }
    let mut output = String::new();
    // A one-row terminal of the same width parses the output as the pane
    // will, so it shows where each row leaves the cursor; a pane's height
    // does not change that.
    let mut probe = Term::new(
        alacritty_terminal::term::Config {
            scrolling_history: 0,
            grapheme_clustering,
            ..Default::default()
        },
        &crate::term::TermSize::new(columns, 1),
        alacritty_terminal::event::VoidListener,
    );
    let mut parser = alacritty_terminal::vte::ansi::Processor::<
        alacritty_terminal::vte::ansi::StdSyncHandler,
    >::new();
    let mut continues = false;
    for (index, (line, wrapped, cells, protected)) in lines.iter().enumerate() {
        let row = output.len();
        let mut start = 0;
        // DECSCA, like the cell modes, comes from validated runs. SGR resets
        // leave it alone, and it is off again before the row ends, so nothing
        // else the row or the new shell writes is protected.
        let mut runs = protected.iter().copied().peekable();
        let mut protecting = false;
        for (cell, &(end, grapheme)) in cells.iter().enumerate() {
            output.push_str(if grapheme {
                "\x1b[?2027l\x1b[?2027h"
            } else {
                "\x1b[?2027l"
            });
            while runs.next_if(|&(_, run_end)| run_end <= cell).is_some() {}
            let protect = runs.peek().is_some_and(|&(first, _)| first <= cell);
            if protect != protecting {
                output.push_str(if protect { "\x1b[1\"q" } else { "\x1b[0\"q" });
                protecting = protect;
            }
            dimmed(&mut output, &line[start..end]);
            start = end;
        }
        if protecting {
            output.push_str("\x1b[0\"q");
        }
        dimmed(&mut output, &line[start..]);
        // A line break clears a pending wrap, so a blank resolves it first in
        // a row of blanks after a wrap, and after a wrapped last row, whose
        // blank continuation the snapshot leaves out.
        if (continues && !prints(line)) || (*wrapped && index + 1 == lines.len()) {
            output.push(' ');
        }
        // A wrap that scrolls fills the new line with the background then in
        // effect, the next character's, and the row writes only the start of
        // it. Erase the rest in the default colours. With a wrap pending, the
        // row reached the last column, which an erase would clear.
        parser.advance(&mut probe, &output.as_bytes()[row..]);
        if !probe.grid().cursor.input_needs_wrap {
            output.push_str("\x1b[0m\x1b[K");
        }
        if !wrapped || index + 1 == lines.len() {
            output.push_str("\r\n");
            parser.advance(&mut probe, b"\r\n");
        }
        continues = *wrapped;
    }
    output.push_str(if grapheme_clustering {
        "\x1b[?2027h"
    } else {
        "\x1b[?2027l"
    });
    output.push_str("\x1b[0m");
    let mut width = 0;
    for ch in divider.chars().filter(|c| !c.is_control()) {
        width += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if width > columns {
            break;
        }
        output.push(ch);
    }
    output.push_str("\r\n");
    Some(output)
}

#[cfg(test)]
mod legacy_readers;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::TermSize;
    use crate::{EventProxy, NamedColor, Point, Waker};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor as GenericProcessor, StdSyncHandler};
    type Processor = GenericProcessor<StdSyncHandler>;
    use std::sync::Arc;

    fn terminal() -> Term<EventProxy> {
        let (tx, _) = crossbeam_channel::unbounded();
        let waker: Waker = Arc::new(|| {});
        Term::new(
            Config {
                scrolling_history: 20_000,
                grapheme_clustering: true,
                ..Config::default()
            },
            &TermSize::new(40, 4),
            EventProxy::new(tx, waker),
        )
    }

    fn texts(rows: &[RestoreRow]) -> Vec<String> {
        rows.iter().map(|row| row.0.clone()).collect()
    }

    /// A 40-column, 10-row terminal with deep history, as `terminal` has.
    fn tall_terminal() -> Term<EventProxy> {
        let (tx, _) = crossbeam_channel::unbounded();
        let waker: Waker = Arc::new(|| {});
        Term::new(
            Config {
                scrolling_history: 20_000,
                grapheme_clustering: true,
                ..Config::default()
            },
            &TermSize::new(40, 10),
            EventProxy::new(tx, waker),
        )
    }

    /// Feed `script` to a tall terminal, save it, and replay the saved rows
    /// into a fresh one. Returns both terminals and the number of rows saved;
    /// saved row `k` is `k` rows below the top of each terminal's history.
    fn round_trip(script: &[u8]) -> (Term<EventProxy>, Term<EventProxy>, usize) {
        let mut source = tall_terminal();
        Processor::new().advance(&mut source, script);
        let saved = snapshot(&source, MAX_RESTORE_LINES, &mut usize::MAX.clone());
        let mut restored = tall_terminal();
        Processor::new().advance(
            &mut restored,
            replay(&saved, "divider", 40, true).unwrap().as_bytes(),
        );
        (source, restored, saved.len())
    }

    /// Cell `col` of the row `k` rows below the top of `term`'s history.
    fn saved_cell(
        term: &Term<EventProxy>,
        k: usize,
        col: usize,
    ) -> &alacritty_terminal::term::cell::Cell {
        let top = term.grid().topmost_line().0;
        &term.grid()[Point::new(Line(top + k as i32), Column(col))]
    }

    /// A tab is stored as a `'\t'` cell. The snapshot used to drop it, which
    /// moved everything after each tab one column left.
    #[test]
    fn restored_rows_keep_the_columns_after_a_tab() {
        for script in [
            &b"x\t=\r\n"[..],
            b"ab\tcd\r\n",
            b"\x1b[31mx\t\x1b[32m=\r\n",
            b"a\tb\tc\r\n",
        ] {
            let (source, restored, rows) = round_trip(script);
            for k in 0..rows {
                for col in 0..40 {
                    let before = saved_cell(&source, k, col);
                    let after = saved_cell(&restored, k, col);
                    let before_c = if before.c == '\t' { ' ' } else { before.c };
                    assert_eq!(after.c, before_c, "{script:?} row {k} column {col}");
                    assert_eq!(after.fg, before.fg, "{script:?} row {k} column {col}");
                }
            }
        }
    }

    /// A row below a soft-wrapped one gets its line when its first character
    /// resolves the wrap. Replay used to set the row's own colours first, so
    /// a scroll there gave the fresh line, and so the row's unwritten tail,
    /// the row's background.
    #[test]
    fn restored_rows_after_a_wrap_keep_a_default_tail() {
        let mut script = b"s\r\n".repeat(10);
        script.extend_from_slice(&[b'a'; 45]);
        script.extend_from_slice(b"\r\n");
        script.extend_from_slice(&b"s\r\n".repeat(4));
        script.extend_from_slice(b"\x1b[5;1H\x1b[48;5;22mXX\x1b[0m");
        let (source, restored, rows) = round_trip(&script);
        for k in 0..rows {
            for col in 0..40 {
                assert_eq!(
                    saved_cell(&restored, k, col).bg,
                    saved_cell(&source, k, col).bg,
                    "row {k} column {col}"
                );
            }
        }
    }

    /// A soft wrap followed by a row holding only blanks stays a soft wrap.
    /// Nothing in the blank row resolved the wrap during replay, so its line
    /// break cleared it.
    #[test]
    fn restored_soft_wraps_survive_a_blank_continuation() {
        let mut script = vec![b'a'; 40];
        script.extend_from_slice(b" \r\nb\r\n");
        // A tab at the end of a full row wraps it without writing, and the
        // blank row it wraps onto is below the cursor, so it is not saved.
        let mut last = vec![b'a'; 40];
        last.extend_from_slice(b"\t\x1b[H");
        for script in [script, last] {
            let (source, restored, rows) = round_trip(&script);
            assert!(saved_cell(&source, 0, 39).flags.contains(Flags::WRAPLINE));
            for k in 0..rows {
                assert_eq!(
                    saved_cell(&restored, k, 39).flags.contains(Flags::WRAPLINE),
                    saved_cell(&source, k, 39).flags.contains(Flags::WRAPLINE),
                    "{script:?} row {k}"
                );
            }
        }
        let mut script = vec![b'a'; 40];
        script.extend_from_slice(b" \r\nb\r\n");
        let (_, restored, _) = round_trip(&script);
        assert_eq!(saved_cell(&restored, 2, 0).c, 'b');
    }

    /// A wrap inside DECSLRM margins goes on at the left margin, which only
    /// the program's margins record, and they are not restored. Saved as a
    /// soft wrap, it would replay as a full-width one: copy would join the
    /// rows with the cells between them, and reflow would merge them. So it
    /// is saved as the end of its row.
    #[test]
    fn a_wrap_at_a_right_margin_is_saved_as_a_row_end() {
        let script = b"\x1b[?69h\x1b[3;6s\x1b[2;3H12345";
        let (source, restored, rows) = round_trip(script);
        assert!(
            saved_cell(&source, 1, 5)
                .flags
                .contains(Flags::PARTIAL_WRAPLINE)
        );
        let saved = snapshot(&source, MAX_RESTORE_LINES, &mut usize::MAX.clone());
        assert_eq!(saved.len(), 3);
        assert!(saved.iter().all(|row| !row.1));
        let text = |term: &Term<EventProxy>, k: usize| -> String {
            (0..40).map(|col| saved_cell(term, k, col).c).collect()
        };
        for k in 0..rows {
            assert_eq!(text(&restored, k), text(&source, k), "row {k}");
            assert!(
                !saved_cell(&restored, k, 39).flags.contains(Flags::WRAPLINE),
                "row {k}"
            );
        }
    }

    /// The blank a wide character leaves at the end of a row it did not fit
    /// keeps that row's attributes. The snapshot skipped it, so replay drew it
    /// in the next row's attributes, and when the next row no longer started
    /// with the wide character, moved that row's first cell into it.
    #[test]
    fn restored_leading_wide_spacers_keep_their_style() {
        let mut script = b"\x1b[7;38;5;196;48;5;22;4m".to_vec();
        script.extend_from_slice(&[b'a'; 39]);
        script.extend_from_slice("\u{4e16}".as_bytes());
        script.extend_from_slice(b"\x1b[2;1H\x1b[0;48;5;22m\x1b[2Kz");
        // The usual case: the next row still starts with the wide character.
        let mut kept = b"\x1b[38;5;196;48;5;22m".to_vec();
        kept.extend_from_slice(&[b'a'; 39]);
        kept.extend_from_slice("\u{4e16}b\r\n".as_bytes());
        for script in [&script, &kept] {
            let (source, restored, rows) = round_trip(script);
            let style = Flags::INVERSE | Flags::UNDERLINE | Flags::WRAPLINE;
            for k in 0..rows {
                for col in 0..40 {
                    let before = saved_cell(&source, k, col);
                    let after = saved_cell(&restored, k, col);
                    let label = format!("{script:?} row {k} column {col}");
                    assert_eq!(after.c, before.c, "{label}");
                    assert_eq!(after.fg, before.fg, "{label}");
                    assert_eq!(after.bg, before.bg, "{label}");
                    assert_eq!(after.flags & style, before.flags & style, "{label}");
                }
            }
        }
        let (_, restored, _) = round_trip(&kept);
        assert!(
            saved_cell(&restored, 0, 39)
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        );
    }

    /// A terminal of `columns` by `rows` with the restore tests' settings.
    fn sized_terminal(columns: usize, rows: usize) -> Term<EventProxy> {
        let (tx, _) = crossbeam_channel::unbounded();
        Term::new(
            Config {
                scrolling_history: 20_000,
                grapheme_clustering: true,
                ..Config::default()
            },
            &TermSize::new(columns, rows),
            EventProxy::new(tx, Arc::new(|| {})),
        )
    }

    /// `script` written to a `from` pane, saved, and replayed into a `to`
    /// pane, beside the same pane resized to `to`'s width, which is what the
    /// restored rows must look like. Height changes no row, and a shorter
    /// pane drops the rows below its cursor, so the height stays. Returns the
    /// restored terminal, that one, and the number of restored rows before
    /// the divider.
    fn restored_and_resized(
        script: &[u8],
        from: (usize, usize),
        to: (usize, usize),
    ) -> (Term<EventProxy>, Term<EventProxy>, usize) {
        let mut source = sized_terminal(from.0, from.1);
        Processor::new().advance(&mut source, script);
        let saved = snapshot(&source, MAX_RESTORE_LINES, &mut usize::MAX.clone());
        let mut restored = sized_terminal(to.0, to.1);
        Processor::new().advance(
            &mut restored,
            replay(&saved, "DIVIDER", to.0, true).unwrap().as_bytes(),
        );
        source.resize(TermSize::new(to.0, from.1));
        let rows = (0..)
            .find(|&k| saved_cell(&restored, k, 0).c == 'D' && saved_cell(&restored, k, 1).c == 'I')
            .unwrap();
        assert!(rows <= source.grid().total_lines(), "{rows} rows restored");
        (restored, source, rows)
    }

    /// The first `rows` rows of `restored` match `expected` cell by cell:
    /// character, colours, text attributes, width and soft wraps. Restored
    /// cells are faint, and a tab comes back as a blank. A spacer that reflow
    /// adds in front of a wide character takes the default style, and one that
    /// replay's wrap adds takes the character's, so a spacer's style counts
    /// only when the pane kept its width.
    fn assert_restored_like(
        restored: &Term<EventProxy>,
        expected: &Term<EventProxy>,
        rows: usize,
        same_width: bool,
        label: &str,
    ) {
        let mask = Flags::BOLD
            | Flags::ITALIC
            | Flags::ALL_UNDERLINES
            | Flags::BLINK
            | Flags::INVERSE
            | Flags::HIDDEN
            | Flags::STRIKEOUT
            | Flags::OVERLINE
            | Flags::WRAPLINE
            | Flags::WIDE_CHAR
            | Flags::WIDE_CHAR_SPACER;
        for k in 0..rows {
            for col in 0..restored.columns() {
                let after = saved_cell(restored, k, col);
                let before = saved_cell(expected, k, col);
                let at = format!("{label}: row {k} column {col}");
                let c = if before.c == '\t' { ' ' } else { before.c };
                assert_eq!(after.c, c, "{at}");
                let spacer = (after.flags | before.flags).contains(Flags::LEADING_WIDE_CHAR_SPACER);
                let mask = if same_width || !spacer {
                    mask
                } else {
                    Flags::WRAPLINE
                };
                assert_eq!(after.flags & mask, before.flags & mask, "{at}");
                if same_width || !spacer {
                    assert_eq!(after.bg, before.bg, "{at}");
                    assert_eq!(after.fg, before.fg, "{at}");
                }
            }
        }
    }

    /// A row's unwritten tail keeps the default background in a one-row pane,
    /// where every wrap scrolls, and in a narrower pane, where a saved row
    /// wraps again. Each new line took the background in effect when its
    /// first character wrapped onto it.
    #[test]
    fn restored_row_tails_keep_the_default_background_in_any_pane() {
        let mut wrapped = b"s\r\n".repeat(10);
        wrapped.extend_from_slice(&[b'a'; 45]);
        wrapped.extend_from_slice(b"\r\n");
        wrapped.extend_from_slice(&b"s\r\n".repeat(4));
        wrapped.extend_from_slice(b"\x1b[5;1H\x1b[48;5;22mXX\x1b[0m");
        let mut one_row = vec![b'a'; 45];
        one_row.extend_from_slice(b"\r\x1b[48;5;22mXX\x1b[0m");
        let mut narrower = b"s\r\n".repeat(12);
        narrower.extend_from_slice(&[b'a'; 30]);
        narrower.extend_from_slice(b"\x1b[48;5;22mXXXXX\x1b[0mbbbbb\r\ns\r\n");
        for (script, from, to) in [
            (&wrapped, (40, 10), (40, 1)),
            (&one_row, (40, 1), (40, 1)),
            (&narrower, (40, 10), (30, 10)),
            (&narrower, (40, 10), (30, 1)),
        ] {
            let (restored, expected, rows) = restored_and_resized(script, from, to);
            let label = format!("{from:?} to {to:?}");
            assert_restored_like(&restored, &expected, rows, from.0 == to.0, &label);
        }
    }

    /// Soft-wrapped rows, wrap-scrolled colours, leading wide spacers, tabs and
    /// a row of blanks come back as they look in the same pane resized: in a
    /// pane of one row, in narrower and wider panes, and at the saved size.
    #[test]
    fn restored_wrapped_text_survives_other_pane_sizes() {
        let mut script = b"s\r\n".repeat(8);
        script.extend_from_slice(&[b'x'; 45]);
        script.extend_from_slice(b"\r\n\x1b[42m");
        script.extend_from_slice(&[b'y'; 50]);
        script.extend_from_slice(b"\x1b[0m\r\na");
        script.extend_from_slice("\u{754c}".repeat(25).as_bytes());
        script.extend_from_slice(b"\r\nx\ty\tz\r\n");
        script.extend_from_slice(&[b'z'; 40]);
        script.extend_from_slice(b" \r\n\x1b[48;5;22m");
        script.extend_from_slice(&[b'w'; 45]);
        script.extend_from_slice(b"\x1b[0m\r\n");
        // A leading spacer whose wide character was erased below it. Reflow
        // drops it at a new wrap, and restore keeps it as a blank, so it is
        // compared only at the saved width.
        let mut stale = b"\x1b[7;38;5;196m".to_vec();
        stale.extend_from_slice(&[b'v'; 39]);
        stale.extend_from_slice("\u{4e16}".as_bytes());
        stale.extend_from_slice(b"\x1b[0m\r\x1b[B\x1b[2Kq\r\n");
        let text = |term: &Term<EventProxy>| {
            let grid = term.grid();
            let all = term.bounds_to_string(
                Point::new(grid.topmost_line(), Column(0)),
                Point::new(grid.bottommost_line(), grid.last_column()),
            );
            let end = all.find("end").expect("saved rows") + 3;
            all[..end].to_string()
        };
        for to in [(40, 10), (40, 1), (40, 2), (30, 10), (30, 1), (50, 10)] {
            let mut script = script.clone();
            if to.0 == 40 {
                script.extend_from_slice(&stale);
            }
            script.extend_from_slice(b"end\r\n");
            let (restored, expected, rows) = restored_and_resized(&script, (40, 10), to);
            let label = format!("{to:?}");
            // Tabs come back as blanks, and the leading spacer before `q` is
            // saved as a blank, which copies as a space.
            let source_text = text(&expected)
                .replacen("x\ty\tz", "x       y       z", 1)
                .replacen("vq", "v q", 1);
            assert_eq!(text(&restored), source_text, "{label}");
            assert_restored_like(&restored, &expected, rows, to.0 == 40, &label);
        }
    }

    /// SGR 5 and 6 both set blink, which the snapshot never recorded.
    #[test]
    fn restored_text_keeps_blink() {
        let (source, restored, _) = round_trip(
            b"\x1b[5mBLINK\x1b[0m \x1b[6mRAPID\x1b[0m \x1b[1;5;31mBOLD-BLINK-RED\x1b[0m",
        );
        for col in 0..26 {
            let before = saved_cell(&source, 0, col);
            let after = saved_cell(&restored, 0, col);
            let mask = Flags::BLINK | Flags::BOLD;
            assert_eq!(after.flags & mask, before.flags & mask, "column {col}");
            assert_eq!(after.fg, before.fg, "column {col}");
        }
        assert!(saved_cell(&restored, 0, 6).flags.contains(Flags::BLINK));
        assert!(
            saved_cell(&restored, 0, 12)
                .flags
                .contains(Flags::BLINK | Flags::BOLD | Flags::DIM)
        );
    }

    /// A width change rewraps rows, so a boundary counted in rows would land
    /// inside the remote output. Carried by lines, it keeps every remote row
    /// out and every whole line after it in, through narrowing and widening,
    /// eviction before or during the reflow, and a boundary inside a line.
    #[test]
    fn a_remote_boundary_moves_with_the_lines_through_a_width_change() {
        let resize = |term: &mut Term<EventProxy>, end: u64, columns: usize, rows: usize| {
            let before = boundary_before_reflow(term, end);
            term.resize(TermSize::new(columns, rows));
            reflowed_boundary(term, before)
        };
        let saved = |term: &Term<EventProxy>, end: u64| {
            texts(&snapshot_from(term, 1000, end, &mut usize::MAX.clone())).concat()
        };
        let remote = "REMOTE_SECRET_ABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n".repeat(3);
        let local: String = (0..8)
            .map(|n| format!("local {n} {}\r\n", "x".repeat(n * 6)))
            .collect();

        // Local lines scrolled past the boundary: they stay, through several
        // narrower and wider sizes.
        let mut term = terminal();
        let mut parser = Processor::new();
        parser.advance(&mut term, remote.as_bytes());
        let mut end = primary_end_row(&term);
        parser.advance(&mut term, local.as_bytes());
        for (columns, rows) in [(10, 4), (13, 4), (80, 4), (25, 7), (40, 3)] {
            end = resize(&mut term, end, columns, rows);
            let text = saved(&term, end);
            assert!(
                !text.contains("REMOTE") && !text.contains("RET_"),
                "{columns}: {text:?}"
            );
            for n in 1..8 {
                assert!(text.contains(&format!("local {n} ")), "{columns}: {text:?}");
            }
        }

        // No line past the boundary yet: everything stays out.
        let mut term = terminal();
        parser.advance(&mut term, remote.as_bytes());
        let end = primary_end_row(&term);
        let end = resize(&mut term, end, 10, 4);
        assert_eq!(saved(&term, end), "");
        parser.advance(&mut term, b"after\r\n".repeat(8).as_slice());
        assert!(saved(&term, end).contains("after"));

        // Remote rows evicted before the reflow, and while it rewraps into
        // more rows than the history holds: nothing stays out.
        for (lines, columns) in [(40, 30), (0, 4)] {
            let (tx, _) = crossbeam_channel::unbounded();
            let mut small = Term::new(
                Config {
                    scrolling_history: 6,
                    ..Config::default()
                },
                &TermSize::new(40, 4),
                EventProxy::new(tx, Arc::new(|| {})),
            );
            parser.advance(&mut small, remote.as_bytes());
            let end = primary_end_row(&small);
            parser.advance(&mut small, b"local\r\n".repeat(lines + 6).as_slice());
            let end = resize(&mut small, end, columns, 4);
            assert!(end <= primary_first_row(&small), "{lines}");
        }

        // A boundary inside a soft-wrapped line keeps that whole line out.
        let mut term = terminal();
        parser.advance(&mut term, b"REMOTE".repeat(10).as_slice());
        let end = primary_end_row(&term) - 3;
        parser.advance(&mut term, local.as_bytes());
        let end = resize(&mut term, end, 20, 4);
        let text = saved(&term, end);
        assert!(!text.contains("REMOTE"), "{text:?}");
        assert!(text.contains("local 7 "), "{text:?}");
    }

    /// Rows a remote session wrote stay out of a snapshot taken from its end
    /// row, whatever happened since, and the grid gives them up only from its
    /// old end: a scrollback clear that leaves them on screen keeps them, and
    /// a reset or eviction does not.
    #[test]
    fn rows_before_a_remote_boundary_stay_out_until_they_leave_the_grid() {
        let mut budget = usize::MAX;
        let mut term = terminal();
        let mut parser = Processor::new();
        parser.advance(&mut term, b"REMOTE-1\r\nREMOTE-2\r\n");
        let end = primary_end_row(&term);
        assert_eq!(primary_first_row(&term), 0);
        assert_eq!(end, 4, "one past the bottom of a 4-row screen");
        parser.advance(
            &mut term,
            b"local-1\r\nlocal-2\r\nlocal-3\r\nlocal-4\r\nlocal-5\r\n",
        );
        let all = texts(&snapshot(&term, 100, &mut budget));
        assert!(all.iter().any(|row| row.contains("REMOTE-1")), "{all:?}");
        let local = texts(&snapshot_from(&term, 100, end, &mut budget));
        assert!(local.iter().all(|row| !row.contains("REMOTE")), "{local:?}");
        // Rows that were on screen when it ended may hold its output too:
        // they stay out, and the rows after them save.
        assert!(
            local
                .iter()
                .all(|row| !row.contains("local-1") && !row.contains("local-2"))
        );
        assert!(local.iter().any(|row| row.contains("local-5")), "{local:?}");
        assert!(
            primary_first_row(&term) < end,
            "the remote rows are still there"
        );

        // A scrollback clear with the remote rows still on screen keeps them.
        let mut term = terminal();
        parser.advance(&mut term, b"REMOTE-1\r\n");
        let end = primary_end_row(&term);
        parser.advance(&mut term, b"local\r\n\x1b[3J");
        assert!(primary_first_row(&term) < end);
        let rows = texts(&snapshot_from(&term, 100, end, &mut budget));
        assert!(rows.iter().all(|row| !row.contains("REMOTE")), "{rows:?}");

        // A reset takes every row the grid held.
        parser.advance(&mut term, b"\x1bc");
        assert!(primary_first_row(&term) >= end);

        // So does eviction from bounded history.
        let (tx, _) = crossbeam_channel::unbounded();
        let waker: Waker = Arc::new(|| {});
        let mut small = Term::new(
            Config {
                scrolling_history: 2,
                ..Config::default()
            },
            &TermSize::new(40, 4),
            EventProxy::new(tx, waker),
        );
        parser.advance(&mut small, b"REMOTE\r\n");
        let end = primary_end_row(&small);
        for _ in 0..8 {
            parser.advance(&mut small, b"local\r\n");
        }
        assert!(primary_first_row(&small) >= end);
        assert!(
            texts(&snapshot_from(&small, 100, end, &mut budget))
                .iter()
                .any(|row| row.contains("local"))
        );
    }

    #[test]
    fn restore_round_trip_attributes_wide_graphemes_and_order() {
        let mut budget = usize::MAX;
        let mut source = terminal();
        Processor::new().advance(
            &mut source,
            "\x1b[1;3;4;38;2;2;45;190;48;5;18;58;5;22m世界 e\u{301} 👩‍💻\x1b[0m".as_bytes(),
        );
        let saved = snapshot(&source, 1000, &mut budget);
        let mut restored = terminal();
        let mut parser = Processor::new();
        parser.advance(
            &mut restored,
            replay(&saved, "Restored divider", 40, true)
                .unwrap()
                .as_bytes(),
        );
        parser.advance(&mut restored, b"new shell output");
        let original = &source.grid()[Point::new(Line(0), Column(0))];
        let cell = &restored.grid()[Point::new(Line(0), Column(0))];
        assert_eq!(cell.c, original.c);
        assert_eq!(cell.fg, original.fg);
        assert_eq!(cell.bg, original.bg);
        assert_eq!(cell.underline_color(), original.underline_color());
        for col in 0..10 {
            let before = &source.grid()[Point::new(Line(0), Column(col))];
            let after = &restored.grid()[Point::new(Line(0), Column(col))];
            assert_eq!(after.c, before.c);
            assert_eq!(after.zerowidth(), before.zerowidth());
            assert_eq!(
                after.flags & (Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::GRAPHEME),
                before.flags & (Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::GRAPHEME)
            );
        }
        assert!(cell.flags.contains(
            Flags::BOLD | Flags::ITALIC | Flags::UNDERLINE | Flags::DIM | Flags::WIDE_CHAR
        ));
        assert!(
            restored.grid()[Point::new(Line(0), Column(1))]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        );
        assert_eq!(
            restored.grid()[Point::new(Line(0), Column(5))].zerowidth(),
            source.grid()[Point::new(Line(0), Column(5))].zerowidth()
        );
        assert_eq!(restored.grid()[Point::new(Line(1), Column(0))].c, 'R');
        assert_eq!(restored.grid()[Point::new(Line(2), Column(0))].c, 'n');
        assert!(
            !restored.grid()[Point::new(Line(2), Column(0))]
                .flags
                .contains(Flags::DIM)
        );
    }

    #[test]
    fn restore_caps_and_primary_screen_only() {
        let mut budget = usize::MAX;
        let mut term = terminal();
        Processor::new().advance(&mut term, b"old\r\nrecent\r\nlatest");
        let rows = snapshot(&term, 2, &mut budget);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].0.contains("recent"));
        assert!(snapshot(&term, 0, &mut budget).is_empty());
        assert!(snapshot(&term, 1000, &mut 1).is_empty());
        Processor::new().advance(&mut term, b"\x1b[?1049hsecret alternate");
        assert_eq!(rows, snapshot(&term, 2, &mut budget));
    }

    #[test]
    fn restore_drops_links_and_controls_and_rejects_hostile_lines() {
        let mut budget = usize::MAX;
        let mut term = terminal();
        Processor::new().advance(
            &mut term,
            b"\x1b]8;;https://private.invalid\x1b\\safe\x1b]8;;\x1b\\\x1b]52;c;payload\x07\x1b[6n",
        );
        let lines = snapshot(&term, 1000, &mut budget);
        assert!(lines.iter().all(|s| valid_line(&s.0)));
        assert!(
            !lines
                .iter()
                .map(|row| row.0.as_str())
                .collect::<String>()
                .contains("private")
        );
        for line in [
            "\x1b]52;c;payload\x07",
            "\x1b[6n",
            "bad\rtext",
            "bad\u{85}",
            "\x1b[31",
            "\x1b[?1m",
        ] {
            assert!(!valid_line(line), "{line:?}");
        }
        assert!(!valid_line(&"x".repeat(MAX_RESTORE_LINE_BYTES + 1)));
    }
    #[test]
    fn restored_cells_preserve_mixed_grapheme_modes_and_reset_for_the_shell() {
        let mut source = terminal();
        Processor::new().advance(&mut source, "\x1b[?2027l👩‍💻 \x1b[?2027h👩‍💻".as_bytes());
        let mut budget = usize::MAX;
        let rows = snapshot(&source, 1000, &mut budget);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut target = Term::new(
            Config::default(),
            &TermSize::new(40, 4),
            EventProxy::new(tx, Arc::new(|| {})),
        );
        let mut parser = Processor::new();
        parser.advance(
            &mut target,
            replay(&rows, "divider", 40, false).unwrap().as_bytes(),
        );
        for col in 0..7 {
            let before = &source.grid()[Point::new(Line(0), Column(col))];
            let after = &target.grid()[Point::new(Line(0), Column(col))];
            assert_eq!(before.c, after.c, "column {col}");
            assert_eq!(before.zerowidth(), after.zerowidth(), "column {col}");
            let mask = Flags::GRAPHEME | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER;
            assert_eq!(before.flags & mask, after.flags & mask, "column {col}");
        }
        parser.advance(&mut target, "👩‍💻".as_bytes());
        assert_eq!(
            target.grid().cursor.point.column.0,
            4,
            "new shell keeps its configured mode"
        );
    }

    #[test]
    fn corrupt_cell_boundaries_are_rejected_without_slicing_or_parsing() {
        for row in [
            ("é".into(), false, vec![(1, true)], vec![]),
            ("abc".into(), false, vec![(4, true)], vec![]),
            ("abc".into(), false, vec![(2, true), (1, false)], vec![]),
            ("\x1b[31mred".into(), false, vec![(2, true)], vec![]),
        ] {
            assert!(!valid_row(&row));
            assert!(replay(&[row], "divider", 40, true).is_none());
        }
    }

    #[test]
    fn corrupt_protected_runs_are_rejected() {
        let cells = vec![(1, false), (2, false), (3, false)];
        for runs in [
            vec![(0, 0)],
            vec![(2, 1)],
            vec![(0, 4)],
            vec![(1, 3), (0, 1)],
            vec![(0, 2), (1, 3)],
        ] {
            let row = ("abc".to_string(), false, cells.clone(), runs);
            assert!(!valid_row(&row));
            assert!(replay(&[row], "divider", 40, true).is_none());
        }
        assert!(valid_row(&(
            "abc".into(),
            false,
            cells,
            vec![(0, 1), (1, 3)]
        )));
    }

    /// DECSCA protection is not SGR, and the snapshot used to drop it, so a
    /// selective erase after a restore wiped the text a program had protected.
    #[test]
    fn restored_protected_text_survives_a_selective_erase() {
        let mut source = terminal();
        Processor::new().advance(&mut source, b"\x1b[1\"qKEEP\x1b[0\"q free\r\nnext");
        let saved = snapshot(&source, 1000, &mut usize::MAX.clone());
        assert_eq!(saved[0].3, vec![(0, 4)]);
        assert_eq!(saved[1].3, vec![]);
        let mut restored = terminal();
        let mut parser = Processor::new();
        parser.advance(
            &mut restored,
            replay(&saved, "divider", 40, true).unwrap().as_bytes(),
        );
        parser.advance(&mut restored, b"new");
        let protected = |term: &Term<EventProxy>, line: i32, col: usize| {
            term.grid()[Point::new(Line(line), Column(col))]
                .flags
                .contains(Flags::PROTECTED)
        };
        assert!((0..4).all(|col| protected(&restored, 0, col)));
        assert!((4..9).all(|col| !protected(&restored, 0, col)));
        // The next row, the divider and the new shell's text stay unprotected.
        for line in 1..4 {
            assert!((0..4).all(|col| !protected(&restored, line, col)));
        }
        parser.advance(&mut restored, b"\x1b[?2J");
        let text: String = (0..9)
            .map(|col| restored.grid()[Point::new(Line(0), Column(col))].c)
            .collect();
        assert_eq!(text, "KEEP     ");
        assert_eq!(restored.grid()[Point::new(Line(1), Column(0))].c, ' ');
    }

    /// Protection follows each cell across wide characters and soft wraps, and
    /// ends with its row.
    #[test]
    fn restored_protection_matches_the_source_cell_by_cell() {
        let mut script =
            b"\x1b[1\"q\xe4\xb8\x96\xe7\x95\x8c\x1b[0\"qab\x1b[1\"qc\x1b[0\"q\r\n".to_vec();
        script.extend_from_slice(b"\x1b[1\"q");
        script.extend_from_slice(&[b'p'; 45]);
        script.extend_from_slice(b"\x1b[0\"q tail\r\n");
        let (source, restored, rows) = round_trip(&script);
        assert!(rows >= 3);
        for k in 0..rows {
            for col in 0..40 {
                assert_eq!(
                    saved_cell(&restored, k, col)
                        .flags
                        .contains(Flags::PROTECTED),
                    saved_cell(&source, k, col).flags.contains(Flags::PROTECTED),
                    "row {k} column {col}"
                );
            }
        }
        assert!(saved_cell(&restored, 0, 1).flags.contains(Flags::PROTECTED));
        assert!(saved_cell(&restored, 2, 4).flags.contains(Flags::PROTECTED));
        assert!(!saved_cell(&restored, 2, 5).flags.contains(Flags::PROTECTED));
    }

    /// Narrowing a pane moves a protected wide character to the next row and
    /// puts an unprotected blank in front of it. The snapshot leaves that
    /// blank out, as it does any such blank in the character's style, so the
    /// restored text gains no space and a wider pane fits the character back
    /// after the row. Replay's wrap writes the blank again from the
    /// character, so it takes the character's protection: no control sets one
    /// cell's protection apart from what is written in it, and rewriting the
    /// character to protect it alone would end the blank's link to it.
    #[test]
    fn restored_reflow_spacer_stays_a_spacer() {
        let mut source = sized_terminal(40, 10);
        let mut script = vec![b'a'; 38];
        script.extend_from_slice("\x1b[1\"q\u{4e16}\x1b[0\"q".as_bytes());
        Processor::new().advance(&mut source, &script);
        source.resize(TermSize::new(39, 10));
        let spacer = saved_cell(&source, 0, 38);
        assert!(spacer.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER));
        assert!(!spacer.flags.contains(Flags::PROTECTED));
        assert!(saved_cell(&source, 1, 0).flags.contains(Flags::PROTECTED));
        let saved = snapshot(&source, MAX_RESTORE_LINES, &mut usize::MAX.clone());
        assert_eq!(saved[0].2.len(), 38, "the blank is not saved as text");
        assert_eq!(
            (saved[1].3.as_slice(), saved[1].2.len()),
            (&[(0, 1)][..], 1)
        );

        let mut narrow = sized_terminal(39, 10);
        Processor::new().advance(
            &mut narrow,
            replay(&saved, "divider", 39, true).unwrap().as_bytes(),
        );
        let blank = saved_cell(&narrow, 0, 38);
        assert!(
            blank
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE)
        );
        assert!(blank.flags.contains(Flags::PROTECTED));
        let wide = saved_cell(&narrow, 1, 0);
        assert_eq!(wide.c, '\u{4e16}');
        assert!(wide.flags.contains(Flags::WIDE_CHAR | Flags::PROTECTED));

        let mut wider = sized_terminal(40, 10);
        Processor::new().advance(
            &mut wider,
            replay(&saved, "divider", 40, true).unwrap().as_bytes(),
        );
        let wide = saved_cell(&wider, 0, 38);
        assert_eq!(wide.c, '\u{4e16}', "the character fits after the a's");
        assert!(wide.flags.contains(Flags::PROTECTED));
        assert!(!saved_cell(&wider, 0, 37).flags.contains(Flags::PROTECTED));
    }

    #[test]
    fn restore_byte_budget_counts_protected_runs() {
        let mut term = terminal();
        // Every other cell protected: 20 runs on each 40-column row.
        let row: Vec<u8> = (0..20)
            .flat_map(|_| b"\x1b[1\"qa\x1b[0\"qb".iter().copied())
            .collect();
        for _ in 0..3 {
            Processor::new().advance(&mut term, &row);
        }
        let mut saved_any = false;
        for limit in (64..4096).step_by(16) {
            let mut budget = limit;
            let rows = snapshot(&term, 1000, &mut budget);
            assert!(rows.iter().all(|row| row.3.len() == 20));
            assert!(
                serde_json::to_vec(&rows).unwrap().len() <= limit,
                "budget {limit}"
            );
            saved_any |= !rows.is_empty();
        }
        assert!(saved_any);
    }

    #[test]
    fn restored_styled_trailing_spaces_keep_their_visible_attributes() {
        let mut source = terminal();
        Processor::new().advance(&mut source, b"\x1b[4;32m   \x1b[0m");
        let mut budget = usize::MAX;
        let rows = snapshot(&source, 1000, &mut budget);
        let mut target = terminal();
        Processor::new().advance(
            &mut target,
            replay(&rows, "divider", 40, true).unwrap().as_bytes(),
        );
        for col in 0..3 {
            let cell = &target.grid()[Point::new(Line(0), Column(col))];
            assert!(cell.flags.contains(Flags::UNDERLINE));
            assert_eq!(cell.fg, AnsiColor::Named(NamedColor::Green));
        }
    }

    #[test]
    fn restored_sgr_resets_cannot_remove_faint_styling() {
        let mut term = terminal();
        let rows = vec![("\x1b[mplain\x1b[22m text".into(), false, vec![], vec![])];
        Processor::new().advance(
            &mut term,
            replay(&rows, "divider", 40, true).unwrap().as_bytes(),
        );
        assert!(
            term.grid()[Point::new(Line(0), Column(0))]
                .flags
                .contains(Flags::DIM)
        );
        assert!(
            term.grid()[Point::new(Line(0), Column(6))]
                .flags
                .contains(Flags::DIM)
        );
        assert!(
            !term.grid()[Point::new(Line(1), Column(0))]
                .flags
                .contains(Flags::DIM)
        );
    }

    #[test]
    fn restore_line_count_and_serialized_byte_budget() {
        let mut term = terminal();
        let text = "row\r\n".repeat(MAX_RESTORE_LINES + 20);
        Processor::new().advance(&mut term, text.as_bytes());
        let mut budget = usize::MAX;
        assert_eq!(
            snapshot(&term, usize::MAX, &mut budget).len(),
            MAX_RESTORE_LINES
        );
        let mut budget = 512;
        let rows = snapshot(&term, 1000, &mut budget);
        assert!(!rows.is_empty());
        assert!(serde_json::to_vec(&rows).unwrap().len() <= 512);
        let mut quoted = terminal();
        Processor::new().advance(&mut quoted, b"\"\\\"\\\"");
        let mut budget = 64;
        let rows = snapshot(&quoted, 1000, &mut budget);
        assert!(serde_json::to_vec(&rows).unwrap().len() <= 64);
    }

    #[test]
    fn restore_row_cap_keeps_complete_graphemes() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut term = Term::new(
            Config::default(),
            &TermSize::new(512, 4),
            EventProxy::new(tx, Arc::new(|| {})),
        );
        for col in 0..512 {
            let cell = &mut term.grid_mut()[Point::new(Line(0), Column(col))];
            cell.c = 'e';
            for _ in 0..30 {
                cell.push_zerowidth('\u{301}');
            }
        }
        let mut budget = usize::MAX;
        let rows = snapshot(&term, 1000, &mut budget);
        let text = &rows[0].0;
        assert!(text.len() <= MAX_RESTORE_LINE_BYTES);
        let bases = text.chars().filter(|&c| c == 'e').count();
        let marks = text.chars().filter(|&c| c == '\u{301}').count();
        assert!(bases > 0 && bases < 512);
        assert_eq!(marks, bases * 30, "never cut a grapheme in half");
    }

    #[test]
    fn restored_scrollback_is_searchable_selectable_and_copyable() {
        use crate::{Selection, SelectionType, Side};
        let text = "needle世界 e\u{301} 👩‍💻";
        let lines: Vec<RestoreRow> = ["before", text, "after", "four", "five"]
            .into_iter()
            .map(|s| (s.into(), false, vec![], vec![]))
            .collect();
        let mut term = terminal();
        Processor::new().advance(
            &mut term,
            replay(&lines, "Restored divider", 40, true)
                .unwrap()
                .as_bytes(),
        );
        let matches = crate::search(&term, "needle");
        assert_eq!(matches.len(), 1);
        assert!(
            matches[0].start.line < 0,
            "fixture must search retained history"
        );
        let point = Point::new(Line(matches[0].start.line), Column(0));
        let mut selection = Selection::new(SelectionType::Lines, point, Side::Left);
        selection.update(Point::new(point.line, Column(39)), Side::Right);
        term.selection = Some(selection);
        assert_eq!(term.selection_to_string().unwrap().trim_end(), text);
    }

    #[test]
    fn restore_preserves_soft_wraps_and_clips_the_divider_to_one_row() {
        let text = "x".repeat(48);
        let mut source = terminal();
        Processor::new().advance(&mut source, text.as_bytes());
        let mut budget = usize::MAX;
        let saved = snapshot(&source, 1000, &mut budget);
        assert!(saved[0].1);
        let mut restored = terminal();
        Processor::new().advance(
            &mut restored,
            replay(&saved, "divider".repeat(20).as_str(), 40, true)
                .unwrap()
                .as_bytes(),
        );
        assert_eq!(restored.grid().cursor.point.line.0, 3);
        assert!(
            restored.grid()[Point::new(Line(0), Column(39))]
                .flags
                .contains(Flags::WRAPLINE)
        );
        use crate::{Selection, SelectionType, Side};
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        selection.update(Point::new(Line(1), Column(7)), Side::Right);
        restored.selection = Some(selection);
        assert_eq!(restored.selection_to_string().unwrap(), text);
    }

    #[cfg(unix)]
    fn spawn_seeded(seed: &str, script: &str) -> crate::Terminal {
        use crate::{
            CursorShape, LaunchOverrides, PtyGeometry, Terminal, TerminalCapabilities,
            WorkingDirectoryPolicy,
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        Terminal::new_with_launch_environment(
            &["/bin/sh".into(), "-c".into(), script.into()],
            None,
            1000,
            0,
            PtyGeometry::from_cell_size(40, 6, 8, 16),
            false,
            CursorShape::Block,
            None,
            "xterm-256color",
            "truecolor",
            &[],
            &LaunchOverrides {
                initial_content: Some(seed),
                ..Default::default()
            },
            false,
            false,
            &crate::shell_startup::ShellStartup::default(),
            TerminalCapabilities::default(),
            WorkingDirectoryPolicy::FallbackToHome,
            tx,
            Arc::new(|| {}),
            None,
        )
        .expect("restore PTY fixture")
    }

    #[cfg(unix)]
    fn wait_for_row(terminal: &crate::Terminal, row: i32, first: char) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while terminal.term.lock().unwrap().grid()[Point::new(Line(row), Column(0))].c != first {
            assert!(
                std::time::Instant::now() < deadline,
                "child output never reached row {row}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn one_row_seed() -> String {
        replay(
            &[("saved output".into(), false, vec![], vec![])],
            "Restored divider",
            40,
            false,
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn restore_is_seeded_before_the_real_child_can_write() {
        let terminal = spawn_seeded(&one_row_seed(), "printf 'new shell output'; read wait");
        wait_for_row(&terminal, 2, 'n');
        let grid = terminal.term.lock().unwrap();
        assert_eq!(grid.grid()[Point::new(Line(0), Column(0))].c, 's');
        assert_eq!(grid.grid()[Point::new(Line(1), Column(0))].c, 'R');
        assert!(
            grid.grid()[Point::new(Line(0), Column(0))]
                .flags
                .contains(Flags::DIM)
        );
        assert!(
            !grid.grid()[Point::new(Line(2), Column(0))]
                .flags
                .contains(Flags::DIM)
        );
    }

    /// Runs on every platform, Windows CI included: Windows parses the seed
    /// but leaves the guard unarmed, so a startup clear behaves as before.
    #[test]
    fn restore_seed_arms_the_clear_guard_except_on_windows() {
        let mut term = terminal();
        let input = Arc::new(std::sync::atomic::AtomicBool::new(false));
        crate::term::seed_restored_content(&mut term, &one_row_seed(), &input);
        assert_eq!(term.grid().cursor.point, Point::new(Line(2), Column(0)));
        assert_eq!(term.restore_clear_guard_armed(), !cfg!(windows));
        Processor::new().advance(&mut term, b"\x1b[H\x1b[2Jprompt$ ");
        let first: String = (0..3)
            .map(|row| term.grid()[Point::new(Line(row), Column(0))].c)
            .collect();
        if cfg!(windows) {
            assert_eq!(first, "p  ");
            assert_eq!(term.history_size(), 2);
        } else {
            assert_eq!(first, "sRp");
            assert_eq!(term.history_size(), 0);
            assert!(
                term.grid()[Point::new(Line(0), Column(0))]
                    .flags
                    .contains(Flags::DIM)
            );
        }
    }

    /// A shell that clears at startup, through the real spawn and reader
    /// path, in the byte orders `tput clear`, macOS `clear` and ncurses 6.6
    /// `clear` send.
    #[cfg(unix)]
    #[test]
    fn restore_survives_a_startup_clear_in_each_byte_order() {
        for clear in [
            "\\033[H\\033[2J",
            "\\033[3J\\033[H\\033[2J",
            "\\033[H\\033[2J\\033[3J",
        ] {
            let terminal = spawn_seeded(
                &one_row_seed(),
                &format!("printf '{clear}prompt$ '; read wait"),
            );
            wait_for_row(&terminal, 2, 'p');
            let term = terminal.term.lock().unwrap();
            assert_eq!(
                term.grid()[Point::new(Line(0), Column(0))].c,
                's',
                "{clear}"
            );
            assert_eq!(
                term.grid()[Point::new(Line(1), Column(0))].c,
                'R',
                "{clear}"
            );
            assert_eq!(
                term.grid().cursor.point,
                Point::new(Line(2), Column(8)),
                "{clear}"
            );
            assert_eq!(term.history_size(), 0, "{clear}");
        }
    }

    /// Once the shell has drawn a prompt, its startup is over; a clear after
    /// the first OSC 133 A prompt mark behaves as it always did.
    #[cfg(unix)]
    #[test]
    fn a_prompt_mark_before_the_clear_disarms_the_guard() {
        let terminal = spawn_seeded(
            &one_row_seed(),
            "printf '\\033]133;A\\007'; printf '\\033[H\\033[2Jprompt$ '; read wait",
        );
        wait_for_row(&terminal, 0, 'p');
        let term = terminal.term.lock().unwrap();
        assert_eq!(term.history_size(), 2);
        assert!(!term.restore_clear_guard_armed());
    }

    /// The same inside a synchronized update, where the prompt mark is
    /// replayed in wire order when the update ends.
    #[cfg(unix)]
    #[test]
    fn a_prompt_mark_inside_a_synchronized_update_disarms_the_guard() {
        let terminal = spawn_seeded(
            &one_row_seed(),
            "printf '\\033[?2026h\\033]133;A\\007\\033[H\\033[2Jprompt$ \\033[?2026l'; read wait",
        );
        wait_for_row(&terminal, 0, 'p');
        let term = terminal.term.lock().unwrap();
        assert_eq!(term.history_size(), 2);
        assert!(!term.restore_clear_guard_armed());
    }

    /// Spawn a restored pane whose child optionally prints `x`, waits for the
    /// test to resize the pane to 10 columns, then clears.
    #[cfg(unix)]
    fn resize_before_the_startup_clear(print_first: bool) -> crate::Terminal {
        let flag = std::env::temp_dir().join(format!(
            "kettle-restore-resize-{}-{print_first}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&flag);
        let script = format!(
            "{}while [ ! -e '{}' ]; do sleep 0.01; done; printf '\\033[H\\033[2Jprompt$ '; read wait",
            if print_first { "printf x; " } else { "" },
            flag.display()
        );
        let mut terminal = spawn_seeded(&one_row_seed(), &script);
        if print_first {
            wait_for_row(&terminal, 2, 'x');
        }
        terminal.resize(10, 6, 8, 16).expect("resize");
        std::fs::write(&flag, b"").expect("release the child");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while terminal.term.lock().unwrap().grid().cursor.point.column != Column(8) {
            assert!(
                std::time::Instant::now() < deadline,
                "the prompt never arrived"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&flag);
        terminal
    }

    /// A resize before the shell prints anything moves the anchor with the
    /// reflowed rows, so the clear still keeps them.
    #[cfg(unix)]
    #[test]
    fn a_resize_before_any_output_reanchors_the_guard() {
        let terminal = resize_before_the_startup_clear(false);
        let term = terminal.term.lock().unwrap();
        let rows: Vec<String> = (0..5)
            .map(|row| {
                (0..10)
                    .map(|col| term.grid()[Point::new(Line(row), Column(col))].c)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            rows,
            ["saved outp", "ut", "Restored d", "ivider", "prompt$"]
        );
        assert_eq!(term.history_size(), 0);
    }

    /// After output, a resize disarms the guard and the clear behaves as it
    /// always did.
    #[cfg(unix)]
    #[test]
    fn a_resize_after_output_disarms_the_guard() {
        let terminal = resize_before_the_startup_clear(true);
        let term = terminal.term.lock().unwrap();
        assert_eq!(term.grid()[Point::new(Line(0), Column(0))].c, 'p');
        assert!(term.history_size() >= 3);
        assert!(!term.restore_clear_guard_armed());
    }
}
