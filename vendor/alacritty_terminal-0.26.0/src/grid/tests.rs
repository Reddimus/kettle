//! Tests for the Grid.

use super::*;

use crate::event::VoidListener;
use crate::term::{Term, cell::Cell, test::TermSize};
use crate::vte::ansi::{Color, NamedColor, Processor};

impl GridCell for usize {
    fn is_empty(&self) -> bool {
        *self == 0
    }

    fn reset(&mut self, template: &Self) {
        *self = *template;
    }

    fn flags(&self) -> &Flags {
        unimplemented!();
    }

    fn flags_mut(&mut self) -> &mut Flags {
        unimplemented!();
    }
}

#[test]
fn submitting_without_a_reader_skips_row_flags_and_command_tracking() {
    // The usize fixture has no flags, so even reading one wrap would panic.
    let mut grid = Grid::<usize>::new(2, 4, 0);
    grid.cursor.point.line = Line(1);
    assert_eq!(grid.mark_cursor_line(), 1);
    assert!(!grid.marked_line.open);
}

#[test]
fn repeated_edits_do_not_copy_the_saved_row() {
    let check = |width, initial: String, batch: Vec<u8>| {
        let mut term = Term::new(Default::default(), &TermSize::new(width, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, initial.as_bytes());
        let capture = |cells: &Row<Cell>| PreviousRow {
            hashes: cells.into_iter().map(|c| u64::from(c.c)).collect(),
            ..PreviousRow::default()
        };
        term.output_snapshot()
            .read(false, u64::from(' '), capture, |grid, output| {
                output.rows.push_back(capture(&grid[Line(0)]));
            });
        let (_, bytes) = cold::alloc_count::allocated_bytes(|| parser.advance(&mut term, &batch));
        assert!(
            bytes < width * size_of::<u64>(),
            "{width} columns, {bytes} bytes"
        );
    };
    for width in [512, 4096] {
        let row = "a".repeat(width);
        check(width, row.clone() + "\r", b" b".repeat(width / 2));
        check(
            width,
            row.clone() + "Z\x1b[H",
            b"\x1b[2G \x1b[Xb\x1b[2Gb".repeat(width),
        );
        check(width, "a".repeat(width - 1), b"\x08\x1b[Xb".repeat(width));
        check(
            width,
            row + &format!("Z\x1b[1;{width}H"),
            b"\x08\x1b[X".repeat(width),
        );
        // Filling the last column again must not map the blanks before it.
        let erase = format!("\x1b[1;{width};1;{width}$z");
        let fill = format!("\x1b[2H\x1b[J\x1b[88;1;1;1;1$x{erase}\x1b[88;1;{width};1;{width}$x");
        check(width, format!("a\x1b[{width}GZ"), fill.into_bytes());
    }
}

#[test]
fn moved_and_erased_cells_keep_the_saved_row_aligned() {
    let capture = |cells: &Row<Cell>| PreviousRow {
        hashes: cells.into_iter().map(|c| u64::from(c.c)).collect(),
        ..PreviousRow::default()
    };
    let edits = ["X", "K", "P", "2P", "@", "2@"];
    let mut term = Term::new(Default::default(), &TermSize::new(5, 1), VoidListener);
    let mut parser: Processor = Processor::new();
    for i in 0..30_usize.pow(3) {
        let edit = |i| format!("\x1b[{}G\x1b[{}", 1 + i % 5, edits[i / 5]);
        let batch = [i, i / 30, i / 900].map(|i| edit(i % 30)).concat();
        parser.advance(&mut term, b"\x1b[2K\rabcde");
        let snapshot = term.output_snapshot();
        snapshot.read(false, u64::from(' '), capture, |_, _| {});
        let row = capture(&term.grid()[Line(0)]);
        term.grid_mut().output.as_mut().unwrap().rows = [row].into();
        parser.advance(&mut term, batch.as_bytes());
        // These edits add no text, so the saved row must match the screen.
        let screen = capture(&term.grid()[Line(0)]).hashes;
        let output = term.grid_mut().output.as_mut().unwrap();
        let saved = &mut output.previous_mut(0).unwrap().hashes;
        saved.resize(5, u64::from(' '));
        assert_eq!(*saved, screen, "{batch:?}");
    }
}

#[test]
fn repeated_edits_do_not_rescan_the_row() {
    use crate::term::cell::SCANNED_CELLS;

    let width = 1024;
    for (initial, edit) in [
        ("\x1b[1023G", "b\x08\x1b[X"),
        ("\x1b[1023G", "b\u{301}\x08\x1b[X"),
        ("a\x1b[1023G", "b\ra\x1b[1023G\x1b[X"),
        ("\x1b[1021G", "x\x1b[Cy\x08\x1b[X\x08\x08\x1b[X"),
        ("", "\rx\x1b[1;1;1;1$z"),
        ("", "\rx\x1b[1;1;1;1${"),
        ("", "\x1b[88;1;1;1;1$x\x1b[89;1;1;1;1$x"),
        ("", "\x1b[512Gx\x1b[1023Gy\x08\x1b[X\x1b[512G\x1b[X"),
        ("", "\x1b[88;1;1;1;1$x\x1b[1;1;1;1$z"),
        ("x", "\x1b[1;1;1;1;1;1;9$v\x1b[1;9;1;9$z"),
        ("", "\t\rx\r\x1b[X"),
        ("", "\x1b[1;1023Hab\x08\x1b[X\x1b[2Hz"),
        ("", "\rx\x1b[1;1;1;1;1$r\r\x1b[X"),
        ("", "\rx\x1b[1;1;1;1$t\r\x1b[X"),
        ("", "\r\u{754c}x\x08\x1b[X"),
        // A wrap over blanks looks for text on its own row.
        ("", "\x1b[1;1024H  "),
        ("", "\x1b[1;1024H \t"),
        ("", "\x1b[1;1024H\u{754c}"),
        ("", "\x1b[1;1024Ha\x1b[1;1024H  "),
        // Saving and dropping the blanks before a wrap counts as a scan.
        ("", "\x1b[1;1024Ha\t\x1b[1;1024H \t"),
        ("", "\x1b[1;1024Ha \x1b[1;1024H  "),
        ("", "\x1b[1;1024Ha\t\x1b[1;1024H\x1b[K\rz\r\x1b[X"),
        ("\x1b[1024GZ\x1b[?69h\x1b[2;1023s", "\x1b[1;1023H  "),
        // The row below is scanned once, whether or not it has text.
        ("\x1b[2H\x1b[2K\x1b[H", "\x1b[1;1024Ha "),
        ("", "\x1b[1;1024Ha \x1b[2;1024Hb"),
        ("\x1b[202H\x1b[2K\x1b[H", "\x1b[201;1024Ha "),
        ("\x1b[202;1024HX\x1b[H", "\x1b[201;1024H  "),
        (
            "\x1b[202H\x1b[2K\x1b[?69h\x1b[2;1024s\x1b[H",
            "\x1b[201;1024Ha ",
        ),
        (
            "\x1b[202H\x1b[2K\x1b[H",
            "\x1b[201;1024Ha\x1b[201;1024H\x1b[X",
        ),
        (
            "\x1b[201;1024HX\x1b[H\x1b[?7l",
            "\x1b[200;1024Ha\x1b[200;1024Hb",
        ),
    ] {
        for height in [4, 205] {
            let mut term = Term::new(
                Default::default(),
                &TermSize::new(width, height),
                VoidListener,
            );
            let mut parser: Processor = Processor::new();
            parser.advance(&mut term, initial.as_bytes());
            let capture = |_: &Row<Cell>| PreviousRow::default();
            term.output_snapshot().read(false, 1, capture, |_, output| {
                // The second row had text when it was read.
                output.rows = vec![PreviousRow::default(); 2].into();
                output.rows[1].hashes.push(2);
            });
            SCANNED_CELLS.set(0);
            parser.advance(&mut term, edit.repeat(width).as_bytes());
            let scanned = SCANNED_CELLS.get();
            assert!(scanned <= 4 * width, "{height} {edit:?}: {scanned}");
        }
    }
}

#[test]
fn edits_keep_the_measured_length_exact() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for width in [3, 70, 4200] {
        let mut term = Term::new(Default::default(), &TermSize::new(width, 3), VoidListener);
        let mut parser: Processor = Processor::new();
        term.output_snapshot()
            .read(false, 1, |_| PreviousRow::default(), |_, _| {});
        for _ in 0..5_000 {
            let (left, right) = (1 + next(width), 1 + next(width));
            let edit = [
                "b c ",
                "\r\u{754c}\x08\t\rb",
                "\u{754c}",
                "\u{2764}\u{fe0f}",
                "\u{301}",
                "\t",
                "\x08",
                "\x1b[2X",
                "\x1b[K",
                "\x1b[P",
                "\x1b[@",
                "\x1b[2*x",
                "\x1b[S",
                "\x1b[?69l",
                &format!("\x1b[?69h\x1b[{};{}s", left.min(right), left.max(right)),
                &format!("\x1b[1;{left}H"),
                &format!("\x1b[2;{left}H"),
                &format!("\x1b[1;{left};1;{right};1$r"),
                &format!("\x1b[1;{left};1;{right}$z"),
                &format!("\x1b[1;{left};1;{right}${{"),
                &format!("\x1b[88;1;{left};1;{right}$x"),
                &format!("\x1b[1;{left};1;{right};1;1;{}$v", 1 + next(width)),
            ][next(22)]
            .to_owned();
            if next(20) == 0 {
                term.mark_cursor_line();
            }
            parser.advance(&mut term, edit.as_bytes());
            // An empty edit always needs the whole row's length.
            let length = term.grid_mut().edited_length(Line(0), Column(0)..Column(0));
            assert_eq!(length, term.grid()[Line(0)].output_length(), "{edit:?}");
            let grid = term.grid_mut();
            let measured = &mut grid.output.as_mut().unwrap().measured;
            for (kind, line, matches) in [
                (
                    TextKind::Output,
                    Line(1),
                    Cell::has_output as fn(&Cell) -> bool,
                ),
                (TextKind::Glyph, Line(0), Cell::has_glyph),
            ] {
                let row = &grid.raw[line];
                let last = measured.last(kind, line, grid.revision.0, row, right);
                assert_eq!(
                    last,
                    row[..Column(right)].iter().rposition(matches),
                    "{edit:?}"
                );
            }
        }
    }
}

#[test]
fn a_long_redraw_bounds_the_work_to_find_hard_breaks() {
    let mut term = Term::new(Default::default(), &TermSize::new(80, 4), VoidListener);
    let mut parser: Processor = Processor::new();
    term.output_snapshot()
        .read(false, 1, |_| PreviousRow::default(), |_, _| {});
    parser.advance(&mut term, b"A\r\n\x1b[H");
    parser.advance(&mut term, &vec![b'x'; 800_000]);
    term.resize(TermSize::new(81, 4));
    let grid = term.grid();
    assert!(grid.cold_store().unwrap().rows() > 9000);
    let ((starts, above), count) =
        cold::alloc_count::allocations(|| grid.output_rows(0, &[], Some((1, 0))));
    assert_eq!((starts, above), (vec![0, 800_000_u64.div_ceil(81)], 1));
    assert!(count < OUTPUT_READ_ROWS as u64, "{count} allocations");
}

#[test]
fn narrowing_a_line_with_spaces_bounds_cold_row_reads() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CAPTURES: AtomicUsize = AtomicUsize::new(0);
    let capture = |cells: &Row<Cell>| {
        CAPTURES.fetch_add(1, Ordering::Relaxed);
        PreviousRow {
            hashes: cells.into_iter().map(|c| u64::from(c.c)).collect(),
            ..PreviousRow::default()
        }
    };
    let mut term = Term::new(Default::default(), &TermSize::new(4096, 2), VoidListener);
    term.grid_mut().update_history(1500);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, &b" b".repeat(2048));
    parser.advance(&mut term, b"\x1b[H");
    term.output_snapshot()
        .read(false, u64::from(' '), capture, |grid, output| {
            output.rows.push_back(capture(&grid[Line(0)]));
        });
    parser.advance(&mut term, b"\x1b[4095Gzz\r\n");
    term.resize(TermSize::new(2, 2));
    assert!(term.grid().cold_store().unwrap().rows() > 1000);
    assert!(CAPTURES.load(Ordering::Relaxed) <= OUTPUT_READ_ROWS);
}

#[test]
fn cutting_a_long_wrap_does_not_walk_cold_rows() {
    for saved in [0, 200] {
        let mut term = Term::new(Default::default(), &TermSize::new(80, 200), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, &[b'x'; 16_000]);
        parser.advance(&mut term, b"\x1b[H");
        let capture = |cells: &Row<Cell>| PreviousRow {
            hashes: vec![1; cells.occupied().0],
            wrapped: cells.last().unwrap().flags.contains(Flags::WRAPLINE),
            ..PreviousRow::default()
        };
        term.output_snapshot()
            .read(false, 0, capture, |grid, output| {
                output
                    .rows
                    .extend((0..saved).map(|i| capture(&grid[Line(i)])));
            });
        term.resize(TermSize::new(4, 200));
        term.resize(TermSize::new(2, 200));
        assert!(term.grid().cold_store().unwrap().rows() >= 7000);
        let before = term.grid().cold_stats().promote.rows;
        cold::shape::counter::take();
        let (_, count) = cold::alloc_count::allocations(|| term.resize(TermSize::new(2, 199)));
        let steps = cold::shape::counter::take();
        assert_eq!(term.grid().cold_stats().promote.rows, before);
        assert!(
            steps <= saved as u64 && count < 200,
            "{steps} steps, {count} allocations"
        );
        if saved != 0 {
            term.resize(TermSize::new(80, 200));
            term.output_snapshot().read(true, 0, capture, |_, output| {
                assert_eq!(output.rows.back().unwrap().hashes.len(), 78);
            });
        }
    }
}

// Clearing an empty screen keeps nothing, with or without history, while a
// line of content is kept through its last non-empty row.
#[test]
fn clear_viewport_moves_only_content_into_history() {
    let mut grid = Grid::<usize>::new(5, 3, 10_000);
    grid.clear_viewport();
    assert_eq!(grid.history_size(), 0, "a blank screen without history");

    grid[Line(1)][Column(0)] = 7;
    grid.clear_viewport();
    assert_eq!(grid.history_size(), 2, "content through its line");
    assert_eq!(grid[Line(-1)][Column(0)], 7);

    grid.clear_viewport();
    assert_eq!(grid.history_size(), 2, "a blank screen with history");
}

// Scrolling a region below the top adds no history, so a scrolled-back
// viewport stays put and never passes the history there is.
#[test]
fn partial_scroll_preserves_scrolled_viewport() {
    let mut grid = Grid::<usize>::new(5, 1, 10_000);
    grid[Line(0)][Column(0)] = 42;
    grid.scroll_up::<usize>(&(Line(0)..Line(5)), 1);
    grid.scroll_display(Scroll::Delta(1));
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.display_offset(), 1);

    for _ in 0..2500 {
        grid.scroll_up::<usize>(&(Line(1)..Line(5)), 1);
    }

    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.display_offset(), 1);
    assert_eq!(*grid.display_iter().next().unwrap().cell, 42);
    assert_eq!(grid.display_iter().count(), 5);

    grid.scroll_up::<usize>(&(Line(0)..Line(5)), 1);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.display_offset(), 2);
    assert_eq!(*grid.display_iter().next().unwrap().cell, 42);
}

// The widest deltas stop at the ends of history instead of overflowing.
#[test]
fn scroll_display_extreme_deltas_clamp_to_history() {
    let mut grid = Grid::<usize>::new(2, 1, 2);
    let region = Line(0)..Line(2);
    grid.scroll_up::<usize>(&region, 1);
    grid.scroll_up::<usize>(&region, 1);
    assert_eq!(grid.history_size(), 2);

    grid.scroll_display(Scroll::Delta(1));
    grid.scroll_display(Scroll::Delta(i32::MAX));
    assert_eq!(grid.display_offset(), 2);
    grid.scroll_display(Scroll::Delta(i32::MIN));
    assert_eq!(grid.display_offset(), 0);
}

// Scroll up moves lines upward.
#[test]
fn scroll_up() {
    let mut grid = Grid::<usize>::new(10, 1, 0);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_up::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 2);
    assert_eq!(grid[Line(0)].occ, 1);
    assert_eq!(grid[Line(1)][Column(0)], 3);
    assert_eq!(grid[Line(1)].occ, 1);
    assert_eq!(grid[Line(2)][Column(0)], 4);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 5);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 6);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 7);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 8);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 9);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 0); // was 0.
    assert_eq!(grid[Line(8)].occ, 0);
    assert_eq!(grid[Line(9)][Column(0)], 0); // was 1.
    assert_eq!(grid[Line(9)].occ, 0);
}

#[test]
fn history_origin_advances_only_when_rows_are_irreversibly_removed() {
    let mut grid = Grid::<usize>::new(2, 1, 2);
    let region = Line(0)..Line(2);

    grid.scroll_up::<usize>(&region, 1);
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.history_origin(), 0);

    grid.scroll_up::<usize>(&region, 1);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.history_origin(), 0);

    // At capacity, the next row reuses the oldest grid-relative coordinate.
    // The origin distinguishes that replacement from the evicted row.
    grid.scroll_up::<usize>(&region, 1);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.history_origin(), 1);

    // Purging history preserves active-row identifiers by moving the origin
    // forward by exactly the number of removed history rows.
    grid.clear_history();
    assert_eq!(grid.history_size(), 0);
    assert_eq!(grid.history_origin(), 3);
}

#[test]
fn height_growth_preserves_retained_row_identifiers() {
    for capacity in [0, 1, 2] {
        let mut grid = Grid::<Cell>::new(2, 1, capacity);
        grid[Line(0)][Column(0)] = cell('a');
        grid[Line(1)][Column(0)] = cell('b');
        if capacity != 0 {
            grid.scroll_up(&(Line(0)..Line(2)), 1);
        }
        let anchors = [('a', 0u64), ('b', 1u64)];

        grid.resize(true, 6, 1);

        assert_eq!(grid.history_origin(), 0, "capacity {capacity}");
        for (content, id) in anchors {
            let line = (id - grid.history_origin()) as i32 - grid.history_size() as i32;
            assert_eq!(grid[Line(line)][Column(0)].c, content);
        }
        grid.scroll_up(&(Line(0)..Line(6)), capacity + 1);
        assert_eq!(
            grid.history_origin(),
            1,
            "real eviction, capacity {capacity}"
        );
    }
}

/// The letters a column of a one-column grid shows from `top` to the bottom
/// of the screen, with a dot for a blank cell.
fn column_text(grid: &Grid<Cell>, top: i32) -> String {
    (top..grid.screen_lines() as i32)
        .map(|line| match grid[Line(line)][Column(0)].c {
            ' ' => '.',
            c => c,
        })
        .collect()
}

/// A screen that shrank below the cursor's line lost only blank lines, so
/// growing it back without taking rows from history gives the same screen:
/// the lines stay in place, the blank lines come back at the bottom, and
/// history keeps its rows and their identifiers. Taking every row back, as
/// `resize` does, moves the screen's content down instead.
#[test]
fn growth_limited_by_history_pull_adds_blank_lines_below() {
    let mut grid = Grid::<Cell>::new(4, 1, 10);
    for (line, c) in ['a', 'b', 'c', 'd'].into_iter().enumerate() {
        grid[Line(line as i32)][Column(0)] = cell(c);
    }
    grid.scroll_up(&(Line(0)..Line(4)), 2);
    grid[Line(2)][Column(0)] = cell('z');
    grid.cursor.point.line = Line(1);
    assert_eq!(column_text(&grid, -2), "abcdz.");

    grid.resize(true, 2, 1);
    assert_eq!(column_text(&grid, -2), "abcd", "the cursor's line fits");

    let mut pulled = grid.clone();
    pulled.resize(true, 4, 1);
    assert_eq!(column_text(&pulled, 0), "abcd", "resize takes history back");
    assert_eq!(pulled.history_size(), 0);

    grid.resize_pulling_history(true, 4, 1, 0);
    assert_eq!(
        column_text(&grid, 0),
        "cd..",
        "the lines below come back blank"
    );
    assert_eq!(column_text(&grid, -2), "abcd..");
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.history_origin(), 0);
    assert_eq!(grid.cursor.point.line, Line(1));
    assert_eq!(grid.display_offset(), 0);

    // A partial allowance takes back the most recent rows only.
    grid.resize(true, 2, 1);
    grid.resize_pulling_history(true, 4, 1, 1);
    assert_eq!(column_text(&grid, 0), "bcd.");
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.cursor.point.line, Line(2));
}

/// With history at its capacity a limited growth still keeps every retained
/// row and its identifier, and a scrolled-back viewport keeps its rows.
#[test]
fn growth_limited_by_history_pull_keeps_a_full_history() {
    for pull in [0, 1] {
        let mut grid = Grid::<Cell>::new(2, 1, 2);
        grid[Line(0)][Column(0)] = cell('a');
        for c in ['b', 'c', 'd'] {
            grid[Line(1)][Column(0)] = cell(c);
            grid.scroll_up(&(Line(0)..Line(2)), 1);
        }
        assert_eq!(column_text(&grid, -2), "bcd.", "a was evicted");
        assert_eq!(grid.history_origin(), 1);
        // `d`'s identifier, as `history_origin` defines row identifiers.
        let id = |grid: &Grid<Cell>| {
            let line = (0..grid.screen_lines() as i32)
                .find(|&line| grid[Line(line)][Column(0)].c == 'd')
                .unwrap();
            grid.history_origin() + grid.history_size() as u64 + line as u64
        };
        let before = id(&grid);
        grid.scroll_display(Scroll::Delta(2));

        grid.resize_pulling_history(true, 4, 1, pull);

        assert_eq!(grid.history_origin(), 1, "pull {pull}");
        assert_eq!(grid.history_size(), 2 - pull, "pull {pull}");
        assert_eq!(id(&grid), before, "pull {pull}");
        let oldest = -(grid.history_size() as i32);
        let blanks = ".".repeat(3 - pull);
        assert_eq!(
            column_text(&grid, oldest),
            format!("bcd{blanks}"),
            "pull {pull}"
        );
        let viewport_top = -(grid.display_offset() as i32);
        assert_eq!(grid[Line(viewport_top)][Column(0)].c, 'b', "pull {pull}");
    }
}

/// Reflow is the other way rows leave the document for good. Narrowing wraps
/// long lines into more rows than the history can hold, and the excess is
/// dropped from the OLDEST end — so the origin has to move with it, exactly as
/// it does for eviction and history purges. Before this, a column resize left
/// the origin untouched while the rows it counted were gone, so a retained
/// anchor pointed at a coordinate unrelated content had taken over.
#[test]
fn history_origin_advances_when_reflow_discards_oldest_rows() {
    // A FULL row is essential: narrowing a sparsely occupied row wraps nothing
    // and discards nothing. An earlier version of this test used one occupied
    // column and passed with the fix reverted — vacuous, which is worse than
    // no test at all.
    let mut grid = Grid::<Cell>::new(1, 8, 1);
    for column in 0..8 {
        grid[Line(0)][Column(column)] = cell(char::from(b'a' + column as u8));
    }
    let origin_before = grid.history_origin();

    // Eight cells at one column each become eight rows, well past the two
    // (`max_scroll_limit + lines`) this grid can hold, so reflow truncates the
    // oldest end.
    grid.resize(true, 1, 1);

    assert!(
        grid.history_origin() > origin_before,
        "reflow overflowed the history but the origin never moved \
         (origin {origin_before} -> {}, total lines {})",
        grid.history_origin(),
        grid.total_lines()
    );
}

#[test]
fn widening_preserves_history_prefix_identifiers_when_bottom_row_is_removed() {
    let mut grid = Grid::<Cell>::new(3, 2, 10);
    grid[Line(0)][Column(0)] = cell('x');
    grid[Line(1)][Column(0)] = cell('y');
    grid.scroll_up(&(Line(0)..Line(3)), 2);
    grid[Line(0)][Column(0)] = cell('a');
    grid[Line(0)][Column(1)] = cell('b');
    grid[Line(0)][Column(1)].flags.insert(Flags::WRAPLINE);
    grid[Line(1)][Column(0)] = cell('c');
    grid[Line(1)][Column(1)] = cell('d');
    grid.cursor.point = Point::new(Line(1), Column(0));

    grid.resize(true, 3, 3);

    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.history_origin(), 0, "retained history prefix moved");
    for (content, id) in [('x', 0u64), ('y', 1u64)] {
        let line = id as i32 - grid.history_origin() as i32 - grid.history_size() as i32;
        assert_eq!(
            grid[Line(line)][Column(0)].c,
            content,
            "retained row id {id}"
        );
    }
}

#[test]
fn history_origin_tracks_limit_reduction_and_full_reset() {
    let mut grid = Grid::<usize>::new(3, 1, 4);
    let region = Line(0)..Line(3);
    for _ in 0..4 {
        grid.scroll_up::<usize>(&region, 1);
    }
    assert_eq!(grid.history_size(), 4);

    grid.update_history(1);
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.history_origin(), 3);

    grid.reset::<usize>();
    assert_eq!(grid.history_size(), 0);
    assert_eq!(
        grid.history_origin(),
        7,
        "reset removes one history row and invalidates all three visible rows"
    );
}

// Scroll down moves lines downward.
#[test]
fn scroll_down() {
    let mut grid = Grid::<usize>::new(10, 1, 0);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_down::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 0); // was 8.
    assert_eq!(grid[Line(0)].occ, 0);
    assert_eq!(grid[Line(1)][Column(0)], 0); // was 9.
    assert_eq!(grid[Line(1)].occ, 0);
    assert_eq!(grid[Line(2)][Column(0)], 0);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 1);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 2);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 3);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 4);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 5);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 6);
    assert_eq!(grid[Line(8)].occ, 1);
    assert_eq!(grid[Line(9)][Column(0)], 7);
    assert_eq!(grid[Line(9)].occ, 1);
}

#[test]
fn scroll_down_with_history() {
    let mut grid = Grid::<usize>::new(10, 1, 1);
    grid.increase_scroll_limit(1);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_down::<usize>(&(Line(0)..Line(10)), 2);

    assert_eq!(grid[Line(0)][Column(0)], 0); // was 8.
    assert_eq!(grid[Line(0)].occ, 0);
    assert_eq!(grid[Line(1)][Column(0)], 0); // was 9.
    assert_eq!(grid[Line(1)].occ, 0);
    assert_eq!(grid[Line(2)][Column(0)], 0);
    assert_eq!(grid[Line(2)].occ, 1);
    assert_eq!(grid[Line(3)][Column(0)], 1);
    assert_eq!(grid[Line(3)].occ, 1);
    assert_eq!(grid[Line(4)][Column(0)], 2);
    assert_eq!(grid[Line(4)].occ, 1);
    assert_eq!(grid[Line(5)][Column(0)], 3);
    assert_eq!(grid[Line(5)].occ, 1);
    assert_eq!(grid[Line(6)][Column(0)], 4);
    assert_eq!(grid[Line(6)].occ, 1);
    assert_eq!(grid[Line(7)][Column(0)], 5);
    assert_eq!(grid[Line(7)].occ, 1);
    assert_eq!(grid[Line(8)][Column(0)], 6);
    assert_eq!(grid[Line(8)].occ, 1);
    assert_eq!(grid[Line(9)][Column(0)], 7);
    assert_eq!(grid[Line(9)].occ, 1);
}

// Test that GridIterator works.
#[test]
fn test_iter() {
    let assert_indexed = |value: usize, indexed: Option<Indexed<&usize>>| {
        assert_eq!(Some(&value), indexed.map(|indexed| indexed.cell));
    };

    let mut grid = Grid::<usize>::new(5, 5, 0);
    for i in 0..5 {
        for j in 0..5 {
            grid[Line(i)][Column(j)] = i as usize * 5 + j;
        }
    }

    let mut iter = grid.iter_from(Point::new(Line(0), Column(0)));

    assert_eq!(None, iter.prev());
    assert_indexed(1, iter.next());
    assert_eq!(Column(1), iter.point().column);
    assert_eq!(0, iter.point().line);

    assert_indexed(2, iter.next());
    assert_indexed(3, iter.next());
    assert_indexed(4, iter.next());

    // Test line-wrapping.
    assert_indexed(5, iter.next());
    assert_eq!(Column(0), iter.point().column);
    assert_eq!(1, iter.point().line);

    assert_indexed(4, iter.prev());
    assert_eq!(Column(4), iter.point().column);
    assert_eq!(0, iter.point().line);

    // Make sure iter.cell() returns the current iterator position.
    assert_eq!(&4, iter.cell());

    // Test that iter ends at end of grid.
    let mut final_iter = grid.iter_from(Point {
        line: Line(4),
        column: Column(4),
    });
    assert_eq!(None, final_iter.next());
    assert_indexed(23, final_iter.prev());
}

#[test]
fn shrink_reflow() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(-2)].len(), 2);
    assert_eq!(grid[Line(-2)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-2)][Column(1)], wrap_cell('2'));

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell('4'));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('5'));
    assert_eq!(grid[Line(0)][Column(1)], Cell::default());
}

#[test]
fn shrink_reflow_uses_blank_rows_below_the_cursor_before_history() {
    // A full line, the cursor on the next row, and two blank rows below it.
    let mut grid = Grid::<Cell>::new(4, 5, 10);
    for (column, character) in "12345".chars().enumerate() {
        grid[Line(0)][Column(column)] = cell(character);
    }
    grid.cursor.point = Point::new(Line(1), Column(0));

    grid.resize(true, 4, 2);

    // The line wraps into three rows. The blank rows make room for them, so
    // nothing leaves the screen and the cursor moves down with the content.
    assert_eq!(grid.total_lines(), 4);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(2)][Column(0)], cell('5'));
    assert_eq!(grid.cursor.point, Point::new(Line(3), Column(0)));

    // With no blank row left below the cursor, wrapping uses history as before.
    grid.resize(true, 4, 1);
    assert_eq!(grid.total_lines(), 6);
    assert_eq!(grid[Line(-2)][Column(0)], wrap_cell('1'));
    assert_eq!(grid[Line(2)][Column(0)], cell('5'));
    assert_eq!(grid.cursor.point, Point::new(Line(3), Column(0)));
}

#[test]
fn shrink_reflow_below_the_cursor_takes_blank_rows_and_keeps_the_cursor() {
    // The cursor on the top row and a full line below it, as a full-screen
    // program leaves it; two blank rows at the bottom.
    let mut grid = Grid::<Cell>::new(4, 5, 10);
    for (column, character) in "12345".chars().enumerate() {
        grid[Line(1)][Column(column)] = cell(character);
    }
    grid.cursor.point = Point::new(Line(0), Column(0));

    grid.resize(true, 4, 2);

    assert_eq!(grid.total_lines(), 4);
    assert_eq!(grid.cursor.point, Point::new(Line(0), Column(0)));
    assert_eq!(grid[Line(1)][Column(0)], cell('1'));
    assert_eq!(grid[Line(3)][Column(0)], cell('5'));
}

#[test]
fn shrink_reflow_in_history_leaves_the_screen_alone() {
    // History holds a full line; on screen, a short line, the cursor and
    // two blank rows.
    let mut grid = Grid::<Cell>::new(4, 5, 10);
    for (column, character) in "abcde".chars().enumerate() {
        grid[Line(0)][Column(column)] = cell(character);
    }
    grid.scroll_up(&(Line(0)..Line(4)), 1);
    grid[Line(0)][Column(0)] = cell('x');
    grid.cursor.point = Point::new(Line(1), Column(0));

    grid.resize(true, 4, 2);

    // Only the history line wrapped, so the screen is as it was.
    assert_eq!(grid.history_size(), 3);
    assert_eq!(grid[Line(-1)][Column(0)], cell('e'));
    assert_eq!(grid[Line(0)][Column(0)], cell('x'));
    assert_eq!(grid.cursor.point, Point::new(Line(1), Column(0)));
}

#[test]
fn shrink_reflow_twice() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(true, 1, 4);
    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(-2)].len(), 2);
    assert_eq!(grid[Line(-2)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-2)][Column(1)], wrap_cell('2'));

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell('4'));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('5'));
    assert_eq!(grid[Line(0)][Column(1)], Cell::default());
}

#[test]
fn shrink_reflow_empty_cell_inside_line() {
    let mut grid = Grid::<Cell>::new(1, 5, 3);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = Cell::default();
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = Cell::default();

    grid.resize(true, 1, 2);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(-1)].len(), 2);
    assert_eq!(grid[Line(-1)][Column(0)], cell('1'));
    assert_eq!(grid[Line(-1)][Column(1)], wrap_cell(' '));

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('3'));
    assert_eq!(grid[Line(0)][Column(1)], cell('4'));

    grid.resize(true, 1, 1);

    assert_eq!(grid.total_lines(), 4);

    assert_eq!(grid[Line(-3)].len(), 1);
    assert_eq!(grid[Line(-3)][Column(0)], wrap_cell('1'));

    assert_eq!(grid[Line(-2)].len(), 1);
    assert_eq!(grid[Line(-2)][Column(0)], wrap_cell(' '));

    assert_eq!(grid[Line(-1)].len(), 1);
    assert_eq!(grid[Line(-1)][Column(0)], wrap_cell('3'));

    assert_eq!(grid[Line(0)].len(), 1);
    assert_eq!(grid[Line(0)][Column(0)], cell('4'));
}

/// A one-column row cannot hold a wide character, so narrowing to one column
/// blanks it and drops its spacer, carrying the spacer's soft wrap, and the
/// cursor stays on the cell it was on. Each pass used to put the character
/// back on the next row, so the reflow never finished.
#[test]
fn shrink_reflow_to_one_column_blanks_wide_chars() {
    let wide = |c| {
        let mut cell = cell(c);
        cell.fg = Color::Named(NamedColor::Red);
        cell.flags.insert(Flags::WIDE_CHAR);
        cell
    };
    let mut spacer = Cell::default();
    spacer.flags.insert(Flags::WIDE_CHAR_SPACER);
    let mut grid = Grid::<Cell>::new(2, 4, 10);
    grid[Line(0)][Column(0)] = cell('c');
    grid[Line(0)][Column(1)] = cell('d');
    grid[Line(0)][Column(2)] = wide('\u{754c}');
    let mut wrapped_spacer = spacer.clone();
    wrapped_spacer.flags.insert(Flags::WRAPLINE);
    grid[Line(0)][Column(3)] = wrapped_spacer;
    grid[Line(1)][Column(0)] = cell('a');
    grid[Line(1)][Column(1)] = wide('\u{754c}');
    grid[Line(1)][Column(2)] = spacer;
    grid[Line(1)][Column(3)] = cell('b');
    grid.cursor.point = Point::new(Line(1), Column(3));

    grid.resize(true, 2, 1);

    let column: Vec<Cell> = (grid.topmost_line().0..=grid.bottommost_line().0)
        .map(|line| grid[Line(line)][Column(0)].clone())
        .collect();
    let mut blank = wrap_cell(' ');
    blank.fg = Color::Named(NamedColor::Red);
    assert_eq!(
        column,
        [
            wrap_cell('c'),
            wrap_cell('d'),
            blank.clone(),
            wrap_cell('a'),
            blank,
            cell('b'),
        ]
    );
    assert_eq!(grid[grid.cursor.point].c, 'b');
    assert!(!grid.cursor.input_needs_wrap);

    // Without reflow the row is cut, and the cut-off glyph is blanked too.
    let mut grid = Grid::<Cell>::new(1, 3, 0);
    grid[Line(0)][Column(0)] = wide('\u{754c}');
    let mut spacer = Cell::default();
    spacer.flags.insert(Flags::WIDE_CHAR_SPACER);
    grid[Line(0)][Column(1)] = spacer;
    grid.resize(false, 1, 1);
    assert_eq!(grid[Line(0)][Column(0)].c, ' ');
    assert!(!grid[Line(0)][Column(0)].flags.contains(Flags::WIDE_CHAR));
}

#[test]
fn widening_joins_the_cursor_row_to_a_partial_line_in_history() {
    let mut grid = Grid::<Cell>::new(2, 2, 1);
    grid[Line(0)][Column(1)] = wrap_cell('b');
    grid[Line(1)][Column(1)] = wrap_cell('d');
    grid.scroll_up(&(Line(0)..Line(2)), 1);
    grid[Line(1)][Column(0)] = cell('e');
    for (column, pending) in [(0, false), (1, true)] {
        let mut exact = grid.clone();
        exact.cursor.point.column = Column(column);
        exact.cursor.input_needs_wrap = pending;
        exact.resize(true, 2, 4);
        assert_eq!(exact[Line(0)][Column(3)].c, 'd');
        assert_eq!(exact.cursor.point, Point::new(Line(0), Column(column + 2)));
        assert_eq!(exact.cursor.input_needs_wrap, pending);
    }
    grid.resize(true, 2, 6);
    assert_eq!(grid[Line(0)][Column(4)].c, 'e');
    assert_eq!(grid.cursor.point, Point::new(Line(0), Column(2)));
}

#[test]
fn grow_reflow() {
    let mut grid = Grid::<Cell>::new(2, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = Cell::default();

    grid.resize(true, 2, 3);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(0)].len(), 3);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], cell('3'));

    // Make sure rest of grid is empty.
    assert_eq!(grid[Line(1)].len(), 3);
    assert_eq!(grid[Line(1)][Column(0)], Cell::default());
    assert_eq!(grid[Line(1)][Column(1)], Cell::default());
    assert_eq!(grid[Line(1)][Column(2)], Cell::default());
}

#[test]
fn grow_reflow_multiline() {
    let mut grid = Grid::<Cell>::new(3, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = wrap_cell('4');
    grid[Line(2)][Column(0)] = cell('5');
    grid[Line(2)][Column(1)] = cell('6');

    grid.resize(true, 3, 6);

    assert_eq!(grid.total_lines(), 3);

    assert_eq!(grid[Line(0)].len(), 6);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], cell('3'));
    assert_eq!(grid[Line(0)][Column(3)], cell('4'));
    assert_eq!(grid[Line(0)][Column(4)], cell('5'));
    assert_eq!(grid[Line(0)][Column(5)], cell('6'));

    // Make sure rest of grid is empty.
    for r in (1..3).map(Line::from) {
        assert_eq!(grid[r].len(), 6);
        for c in 0..6 {
            assert_eq!(grid[r][Column(c)], Cell::default());
        }
    }
}

#[test]
fn grow_reflow_disabled() {
    let mut grid = Grid::<Cell>::new(2, 2, 0);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = wrap_cell('2');
    grid[Line(1)][Column(0)] = cell('3');
    grid[Line(1)][Column(1)] = Cell::default();

    grid.resize(false, 2, 3);

    assert_eq!(grid.total_lines(), 2);

    assert_eq!(grid[Line(0)].len(), 3);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], wrap_cell('2'));
    assert_eq!(grid[Line(0)][Column(2)], Cell::default());

    assert_eq!(grid[Line(1)].len(), 3);
    assert_eq!(grid[Line(1)][Column(0)], cell('3'));
    assert_eq!(grid[Line(1)][Column(1)], Cell::default());
    assert_eq!(grid[Line(1)][Column(2)], Cell::default());
}

#[test]
fn shrink_reflow_disabled() {
    let mut grid = Grid::<Cell>::new(1, 5, 2);
    grid[Line(0)][Column(0)] = cell('1');
    grid[Line(0)][Column(1)] = cell('2');
    grid[Line(0)][Column(2)] = cell('3');
    grid[Line(0)][Column(3)] = cell('4');
    grid[Line(0)][Column(4)] = cell('5');

    grid.resize(false, 1, 2);

    assert_eq!(grid.total_lines(), 1);

    assert_eq!(grid[Line(0)].len(), 2);
    assert_eq!(grid[Line(0)][Column(0)], cell('1'));
    assert_eq!(grid[Line(0)][Column(1)], cell('2'));
}

#[test]
fn accurate_size_hint() {
    let grid = Grid::<Cell>::new(5, 5, 2);

    size_hint_matches_count(grid.iter_from(Point::new(Line(0), Column(0))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(2), Column(3))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(4), Column(4))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(4), Column(2))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(10), Column(10))));
    size_hint_matches_count(grid.iter_from(Point::new(Line(2), Column(10))));

    let mut iterator = grid.iter_from(Point::new(Line(3), Column(1)));
    iterator.next();
    iterator.next();
    size_hint_matches_count(iterator);

    size_hint_matches_count(grid.display_iter());
}

fn size_hint_matches_count<T>(iter: impl Iterator<Item = T>) {
    let iterator = iter.into_iter();
    let (lower, upper) = iterator.size_hint();
    let count = iterator.count();
    assert_eq!(lower, count);
    assert_eq!(upper, Some(count));
}

// https://github.com/rust-lang/rust-clippy/pull/6375
#[allow(clippy::all)]
fn cell(c: char) -> Cell {
    let mut cell = Cell::default();
    cell.c = c;
    cell
}

fn wrap_cell(c: char) -> Cell {
    let mut cell = cell(c);
    cell.flags.insert(Flags::WRAPLINE);
    cell
}

/// `scroll_up` as it was before regions moved as one slice rotation.
fn reference_scroll_up(grid: &mut Grid<usize>, region: &Range<Line>, positions: usize) {
    if region.end - region.start <= positions && region.start != 0 {
        for i in (region.start.0..region.end.0).map(Line::from) {
            grid.raw[i].reset(&grid.cursor.template);
        }
        return;
    }
    if region.start == 0 {
        let history_before = grid.history_size();
        grid.increase_scroll_limit(positions);
        // The offset follows history, which only a top-anchored scroll adds.
        if grid.display_offset != 0 {
            grid.display_offset = min(grid.display_offset + positions, grid.history_size());
        }
        let history_added = grid.history_size().saturating_sub(history_before);
        let evicted = positions.saturating_sub(history_added);
        grid.history_origin = grid.history_origin.saturating_add(evicted as u64);
        for i in (0..region.start.0).rev().map(Line::from) {
            grid.raw.swap(i, i + positions);
        }
        grid.raw.rotate(-(positions as isize));
        let screen_lines = grid.screen_lines() as i32;
        for i in (region.end.0..screen_lines).rev().map(Line::from) {
            grid.raw.swap(i, i - positions);
        }
    } else {
        for i in (region.start.0..region.end.0 - positions as i32).map(Line::from) {
            grid.raw.swap(i, i + positions);
        }
    }
    for i in (region.end.0 - positions as i32..region.end.0).map(Line::from) {
        grid.raw[i].reset(&grid.cursor.template);
    }
}

/// `scroll_down` as it was before regions moved as one slice rotation.
fn reference_scroll_down(grid: &mut Grid<usize>, region: &Range<Line>, positions: usize) {
    if region.end - region.start <= positions {
        for i in (region.start.0..region.end.0).map(Line::from) {
            grid.raw[i].reset(&grid.cursor.template);
        }
        return;
    }
    if grid.max_scroll_limit == 0 {
        let screen_lines = grid.screen_lines() as i32;
        for i in (region.end.0..screen_lines).map(Line::from) {
            grid.raw.swap(i, i - positions as i32);
        }
        grid.raw.rotate_down(positions);
        for i in (0..positions).map(Line::from) {
            grid.raw[i].reset(&grid.cursor.template);
        }
        for i in (0..region.start.0).map(Line::from) {
            grid.raw.swap(i, i + positions);
        }
    } else {
        let range = (region.start + positions).0..region.end.0;
        for line in range.rev().map(Line::from) {
            grid.raw.swap(line, line - positions);
        }
        let range = region.start.0..(region.start + positions).0;
        for line in range.rev().map(Line::from) {
            grid.raw[line].reset(&grid.cursor.template);
        }
    }
}

/// Every retained row, top of history first, with its `occ`.
fn snapshot(grid: &Grid<usize>) -> Vec<(usize, usize)> {
    let top = -(grid.history_size() as i32);
    (top..grid.screen_lines() as i32)
        .map(|line| {
            let row = &grid[Line(line)];
            (row[Column(0)], row.occ)
        })
        .collect()
}

/// Scrolling a region moves its rows as one slice rotation when they sit
/// contiguously in the ring buffer, and row by row when they wrap. Either way
/// every line, history row, `occ`, and offset must match the row-by-row swap
/// the grid used before, with and without scrollback.
#[test]
fn region_scrolls_match_the_row_by_row_swap() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };

    let mut value = 1;
    for _ in 0..4000 {
        let lines = 3 + next(10);
        let history = [0, 3, 7][next(3)];
        let mut grid = Grid::<usize>::new(lines, 1, history);

        // Scroll the full screen a random number of times, writing fresh rows,
        // so the ring buffer starts at a random offset and regions often wrap.
        for _ in 0..next(3 * (lines + history) + 1) {
            for line in 0..lines {
                grid[Line(line as i32)][Column(0)] = value;
                value += 1;
            }
            grid.scroll_up::<usize>(&(Line(0)..Line(lines as i32)), 1 + next(2));
        }
        for line in 0..lines {
            grid[Line(line as i32)][Column(0)] = value;
            value += 1;
        }
        if history > 0 && next(4) == 0 {
            grid.scroll_display(Scroll::Delta(1 + next(history) as i32));
        }

        let start = next(lines);
        let end = start + 1 + next(lines - start);
        let region = Line(start as i32)..Line(end as i32);
        let positions = 1 + next(end - start);
        let up = next(2) == 0;

        let mut expected = grid.clone();
        if up {
            grid.scroll_up::<usize>(&region, positions);
            reference_scroll_up(&mut expected, &region, positions);
        } else {
            grid.scroll_down::<usize>(&region, positions);
            reference_scroll_down(&mut expected, &region, positions);
        }

        let case = format!(
            "{} {region:?} by {positions}, {lines} lines, history {history}",
            if up { "up" } else { "down" }
        );
        assert_eq!(snapshot(&grid), snapshot(&expected), "{case}");
        assert_eq!(grid.display_offset, expected.display_offset, "{case}");
        assert_eq!(grid.history_origin, expected.history_origin, "{case}");
    }
}

/// History grown far past the old fixed reservation (1000 rows) keeps every
/// row in order: geometric reservation changes when the ring is rezeroed, not
/// what it holds.
#[test]
fn history_growth_keeps_rows_in_order() {
    let rows = 25_000;
    let mut grid = Grid::<usize>::new(3, 1, rows);
    for id in 1..=rows {
        grid[Line(2)][Column(0)] = id;
        grid.scroll_up(&(Line(0)..Line(3)), 1);
    }

    assert_eq!(grid.history_size(), rows);
    // The newest row is on the screen, one line above the bottom.
    assert_eq!(grid[Line(1)][Column(0)], rows);
    for back in 0..rows - 1 {
        let line = Line(1 - 1 - back as i32);
        assert_eq!(grid[line][Column(0)], rows - 1 - back, "line {line:?}");
    }
}
