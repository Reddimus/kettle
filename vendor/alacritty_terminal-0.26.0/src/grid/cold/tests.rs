//! Tests for the cold-line codec, shapes and rewrap: round trips, layout
//! and regularity against scans, the rewrap against the grid's reflow loop
//! and against `Grid::resize` itself, the review's shapes, what the M0
//! model found, and lines past `u32::MAX` cells.

use std::sync::Arc;
use std::time::Instant;

use crate::grid::{Dimensions, Grid, Row};
use crate::index::{Column, Line};
use crate::term::cell::{Cell, CellExtra, Flags, Hyperlink};
use crate::vte::ansi::{Color, NamedColor, Rgb};

use super::codec::{
    self, BlockBuilder, Caps, K_LEAD, K_NARROW, K_WIDE, K_WIDE_LONE, MAX_BLOCK_CELLS,
    MAX_BLOCK_RECORDS, MAX_FRAME_BYTES, RecMeta,
};
use super::fuzzing::{
    self, Entropy, Mix, Pen, Rng, check_codec, check_rewrap, decode_all, encode, is_regular,
    link_pool, print_text, printed_line,
};
use super::reference::reflow_ref;
use super::rewrap::{self, ALL, State};
use super::shape::Shape;

/// Seeds for the property tests; `COLD_SEEDS` raises it.
fn seeds(default: u64) -> u64 {
    std::env::var("COLD_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn cell(c: char) -> Cell {
    Cell {
        c,
        ..Cell::default()
    }
}

fn tiny_caps(e: &mut Rng) -> Caps {
    Caps {
        block_text: 1 + e.below(512) as usize,
        block_attr: 1 + e.below(1024) as usize,
        block_records: 1 + e.below(16) as usize,
        seg_cells: 1 + e.below(300) as usize,
        seg_text: 1 + e.below(300) as usize,
    }
}

// ------------------------------------------------------------ round trips

#[test]
fn random_rows_round_trip_at_every_cap() {
    let links = link_pool();
    let mut checked = 0;
    for seed in 0..seeds(400) {
        let mut e = Rng::new(seed);
        let width = 1 + e.below(120) as usize;
        let caps = if e.chance(1, 3) {
            Caps::PRODUCT
        } else {
            tiny_caps(&mut e)
        };
        let lines = 1 + e.below(10) as usize;
        let rows = fuzzing::rows(&mut e, width, lines, Mix::Any, &links);
        let (enc, _) = check_codec(&rows, width, &caps);
        checked += enc.lines.len();
    }
    eprintln!("{checked} lines checked");
    assert!(checked > 600, "only {checked} lines checked");
}

#[test]
fn every_flag_colour_and_extra_round_trips() {
    let link = Hyperlink::new(Some("id"), "https://example.test/".into());
    let mut cells = Vec::new();
    for bit in 0..21 {
        let flags = Flags::from_bits_truncate(1 << bit);
        cells.push(Cell {
            c: 'f',
            flags,
            ..Cell::default()
        });
        cells.push(Cell {
            c: ' ',
            flags,
            ..Cell::default()
        });
    }
    let colours = [
        Color::Named(NamedColor::Red),
        Color::Named(NamedColor::Cursor),
        Color::Named(NamedColor::DimForeground),
        Color::Indexed(0),
        Color::Indexed(255),
        Color::Spec(Rgb { r: 0, g: 0, b: 0 }),
        Color::Spec(Rgb {
            r: 255,
            g: 128,
            b: 1,
        }),
    ];
    for &fg in &colours {
        for &bg in &colours {
            cells.push(Cell {
                c: 'c',
                fg,
                bg,
                ..Cell::default()
            });
        }
    }
    for &ul in &colours {
        let mut c = cell('u');
        c.set_underline_color(Some(ul));
        cells.push(c);
    }
    let mut linked = cell('l');
    linked.set_hyperlink(Some(link.clone()));
    cells.push(linked.clone());
    cells.push(linked);
    for marks in [0, 1, 2, 29, 30] {
        let mut c = cell('e');
        for _ in 0..marks {
            c.push_zerowidth('\u{301}');
        }
        cells.push(c);
    }
    // Extra storage present but empty, which differs from none.
    cells.push(Cell {
        extra: Some(Arc::new(CellExtra::default())),
        ..cell('x')
    });
    cells.push(Cell {
        extra: Some(Arc::new(CellExtra::default())),
        ..Cell::default()
    });
    cells.push(cell('\t'));
    cells.push(cell('\u{10ffff}'));
    cells.push(cell('\n'));
    let width = 37;
    let mut rows = Vec::new();
    for chunk in cells.chunks(width) {
        let mut row = Row::new(width);
        for (i, c) in chunk.iter().enumerate() {
            row[Column(i)] = c.clone();
        }
        rows.push(row);
    }
    // Each row its own line; and all of them as one wrapped line.
    check_codec(&rows, width, &Caps::PRODUCT);
    let last = rows.len() - 1;
    for row in &mut rows[..last] {
        row[Column(width - 1)].flags.insert(Flags::WRAPLINE);
    }
    check_codec(&rows, width, &Caps::PRODUCT);
    for seed in 0..20 {
        check_codec(&rows, width, &tiny_caps(&mut Rng::new(seed)));
    }
}

#[test]
fn decoded_links_are_the_cells_own_allocations() {
    let links = link_pool();
    let mut row = Row::new(8);
    for (i, link) in links.iter().enumerate() {
        let mut c = cell('a');
        c.set_hyperlink(Some(link.clone()));
        row[Column(i)] = c;
    }
    let enc = encode(std::slice::from_ref(&row), 8, &Caps::PRODUCT);
    // `a` twice, its twin and two others: four allocations.
    assert_eq!(enc.blocks[0].links().len(), 4);
    let lines = decode_all(&enc);
    for (i, link) in links.iter().enumerate() {
        let got = lines[0].written[i].hyperlink().unwrap();
        assert_eq!(got.allocation(), link.allocation());
    }
}

#[test]
fn records_list_the_links_they_use() {
    let links = link_pool();
    let mut b = BlockBuilder::new(4);
    let lined = |l: &[usize]| {
        let mut row = Row::new(4);
        for (i, &k) in l.iter().enumerate() {
            let mut c = cell('a');
            c.set_hyperlink(Some(links[k].clone()));
            row[Column(i)] = c;
        }
        row
    };
    let rows = [lined(&[0, 3, 0]), lined(&[]), lined(&[3, 2, 1])];
    let mut used = Vec::new();
    for row in &rows {
        b.begin_line();
        b.begin_record();
        b.push_cells(&row[..], row.occ, false);
        b.end_record(false, 0);
        used.push(b.record_links().to_vec());
    }
    // Links 0 and 1 are one allocation; 2 is its twin, a separate one.
    assert_eq!(used, vec![vec![0, 1], vec![], vec![1, 2, 0]]);
}

/// The attribute cache keys on the address of a cell's extra storage. The
/// same allocation changed in place between rows must not reuse the
/// attribute of what it held before.
#[test]
fn the_attribute_cache_drops_addresses_at_row_ends() {
    let width = 4;
    let mut row = Row::new(width);
    let mut c = cell('a');
    c.set_underline_color(Some(Color::Named(NamedColor::Red)));
    row[Column(0)] = c;
    let mut b = BlockBuilder::new(width);
    b.begin_line();
    b.begin_record();
    b.push_cells(&row[..], row.occ, false);
    b.end_record(false, 0);
    let before = Arc::as_ptr(row[Column(0)].extra.as_ref().unwrap());
    // Uniquely owned, so this changes the allocation in place.
    row[Column(0)].set_underline_color(Some(Color::Named(NamedColor::Blue)));
    assert_eq!(Arc::as_ptr(row[Column(0)].extra.as_ref().unwrap()), before);
    b.begin_line();
    b.begin_record();
    b.push_cells(&row[..], row.occ, false);
    b.end_record(false, 0);
    let d = codec::decode_block(&b.seal()).unwrap();
    assert_eq!(
        d.record(0)[0].underline_color(),
        Some(Color::Named(NamedColor::Red))
    );
    assert_eq!(
        d.record(1)[0].underline_color(),
        Some(Color::Named(NamedColor::Blue))
    );
}

#[test]
fn trailing_defaults_of_a_last_row_are_dropped_and_interior_rows_kept() {
    let width = 10;
    let rows = print_text(width, &Pen::default(), "abcdefghijkl");
    assert_eq!(rows.len(), 2);
    let enc = encode(&rows, width, &Caps::PRODUCT);
    let lines = decode_all(&enc);
    assert_eq!(lines[0].written.len(), 12);
    assert_eq!(lines[0].recs[0].rows(width), 2);
    // Typed spaces are stored; reflow cuts them, so they are the tail.
    let typed = print_text(width, &Pen::default(), "ab   ");
    let lines = decode_all(&encode(&typed, width, &Caps::PRODUCT));
    assert_eq!(lines[0].written.len(), 5);
    assert_eq!(lines[0].recs[0].tail_empty, 3);
}

#[test]
fn an_erased_continuation_row_is_an_extra_row() {
    let width = 6;
    for bg in [Color::Named(NamedColor::Background), Color::Indexed(4)] {
        let mut rows = print_text(width, &Pen::default(), "abcdefg");
        rows[1].reset(&Cell {
            bg,
            ..Cell::default()
        });
        let (enc, lines) = check_codec(&rows, width, &Caps::PRODUCT);
        let extra = if bg == Color::Named(NamedColor::Background) {
            1
        } else {
            0
        };
        assert_eq!(lines[0].recs[0].extra_rows, extra);
        assert_eq!(lines[0].shape(width as u32).k0, 2);
        assert!(!enc.lines[0].irregular);
    }
}

#[test]
fn a_line_split_across_blocks_keeps_its_regularity_state() {
    // A leading spacer ends the block's last row; the next block's first
    // row must start with the wide character, or the line is irregular.
    let width = 5;
    let rows = print_text(width, &Pen::default(), "abcd\u{4e16}x");
    assert!(
        rows[0][Column(4)]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER)
    );
    let caps = Caps {
        block_records: 1,
        seg_cells: 1,
        ..Caps::PRODUCT
    };
    let (enc, _) = check_codec(&rows, width, &caps);
    assert_eq!(enc.blocks.len(), 2);
    assert!(!enc.lines[0].irregular);
    let mut broken = rows.clone();
    broken[1][Column(0)] = cell('z');
    broken[1][Column(1)] = cell('z');
    let (enc, _) = check_codec(&broken, width, &caps);
    assert_eq!(enc.blocks.len(), 2);
    assert!(enc.lines[0].irregular);
}

#[test]
fn an_open_block_can_be_read_before_it_seals() {
    let width = 8;
    let rows = print_text(width, &Pen::default(), "first line!");
    let mut b = BlockBuilder::new(width);
    b.begin_line();
    b.begin_record();
    for (i, row) in rows.iter().enumerate() {
        b.push_cells(&row[..], row.occ, i + 1 < rows.len());
    }
    b.end_record(false, 0);
    b.begin_line();
    b.begin_record();
    b.push_cells(&rows[0][..], rows[0].occ, true);
    let peek = codec::decode_block(&b.peek()).unwrap();
    assert_eq!(peek.layout.recs.len(), 1);
    assert_eq!(peek.record(0).len(), 11);
}

// ------------------------------------------------------------- decoding

#[test]
fn the_decoder_never_panics_on_random_or_damaged_input() {
    let mut e = Rng::new(7);
    for _ in 0..seeds(3000) {
        let len = e.below(600) as usize;
        let data: Vec<u8> = (0..len).map(|_| e.below(256) as u8).collect();
        fuzzing::decode(&data);
    }
}

#[test]
fn the_codec_target_holds_on_random_input() {
    let mut e = Rng::new(11);
    for _ in 0..seeds(600) {
        let len = e.below(2000) as usize;
        let data: Vec<u8> = (0..len).map(|_| e.below(256) as u8).collect();
        fuzzing::codec(&data);
    }
}

#[test]
fn the_decoder_refuses_counts_past_its_bounds_before_allocating() {
    let rows = print_text(8, &Pen::default(), "hello");
    let enc = encode(&rows, 8, &Caps::PRODUCT);
    let [text, layout, attrs] = enc.blocks[0].parts().map(|(n, d, z)| (n, d.to_vec(), z));
    let rebuild = |records: u32, layout: (u32, Vec<u8>, bool)| {
        codec::Block::from_parts(
            8,
            records,
            [text.clone(), layout, attrs.clone()],
            Vec::new(),
        )
    };
    let mut scratch = Vec::new();
    // More records than the frame has bytes for, or than a block holds.
    assert!(codec::parse_layout(&rebuild(1000, layout.clone()), &mut scratch).is_none());
    let huge = rebuild(MAX_BLOCK_RECORDS as u32 + 1, (0, Vec::new(), false));
    assert!(codec::parse_layout(&huge, &mut scratch).is_none());
    // A raw size past the frame cap is refused before anything is reserved.
    let big = rebuild(1, (MAX_FRAME_BYTES as u32 + 1, vec![0; 4], true));
    assert!(codec::decode_block(&big).is_none());
    // One record claiming more cells than a block holds.
    let mut claim = vec![0u8]; // non-trivial, many runs, last record
    claim.push(1); // one entry
    claim.push(1); // narrow, one scalar
    let mut v = MAX_BLOCK_CELLS as u64 + 1;
    while v >= 0x80 {
        claim.push(v as u8 | 0x80);
        v >>= 7;
    }
    claim.push(v as u8);
    let n = claim.len() as u32;
    assert!(codec::parse_layout(&rebuild(1, (n, claim, false)), &mut scratch).is_none());
    // An attribute table longer than a block holds cells, though the frame
    // has the bytes for it, is refused.
    let mut table = Vec::new();
    let mut v = MAX_BLOCK_CELLS as u64 + 1;
    while v >= 0x80 {
        table.push(v as u8 | 0x80);
        v >>= 7;
    }
    table.push(v as u8);
    table.resize(table.len() + 5 * (MAX_BLOCK_CELLS + 1), 0);
    let long = codec::Block::from_parts(
        8,
        1,
        [text.clone(), layout.clone(), (table.len() as u32, table, false)],
        Vec::new(),
    );
    assert!(codec::decode_block(&long).is_none());
    // Width zero and a width past the cap.
    for width in [0, 70_000] {
        let block = codec::Block::from_parts(
            width,
            1,
            [text.clone(), layout.clone(), attrs.clone()],
            vec![],
        );
        assert!(codec::decode_block(&block).is_none());
    }
}

/// The open block's sizes count a closed record once, so `full` (called
/// after `end_record`) and `cut` see the block as it is.
#[test]
fn a_closed_record_counts_once_in_the_open_block() {
    let red = Pen { fg: Color::Named(NamedColor::Red), ..Pen::default() };
    let pens = [Pen::default(), red];
    let mut b = BlockBuilder::new(8);
    let mut closed = 0;
    for (i, text) in ["hello", "a longer line that wraps"].iter().enumerate() {
        let rows = print_text(8, &pens[i], text);
        b.begin_line();
        b.begin_record();
        for (r, row) in rows.iter().enumerate() {
            b.push_cells(&row[..], row.occ, r + 1 < rows.len());
        }
        let open = b.cells();
        let info = b.end_record(false, 0);
        closed += info.cells as usize;
        assert_eq!(b.cells(), closed);
        assert_eq!(b.cells(), open);
        assert_eq!((b.rec_cells(), b.rec_text()), (0, 0));
        let attr = b.attr_len();
        b.begin_record();
        assert_eq!(b.attr_len(), attr, "line {i}");
        assert_eq!(b.cells(), closed);
        b.end_record(false, 0);
    }
}

// ------------------------------------------------------- layout and shape

#[test]
fn shapes_match_a_scan_of_the_cells() {
    // `check_codec` compares every complete line's shape with a scan; this
    // makes sure lines with wide characters, wide-alone cells and leading
    // spacers are among them.
    let links = link_pool();
    let (mut wide, mut lone, mut leads) = (0, 0, 0);
    for seed in 0..seeds(300) {
        let mut e = Rng::new(seed);
        let width = 2 + e.below(40) as usize;
        let rows = fuzzing::rows(&mut e, width, 6, Mix::Regular, &links);
        let (_, lines) = check_codec(&rows, width, &tiny_caps(&mut e));
        for line in &lines {
            for (rec, map) in line.recs.iter().zip(&line.maps) {
                let _ = rec;
                for &(tag, n) in map {
                    match codec::tag_kind(tag) {
                        K_WIDE => wide += n,
                        K_WIDE_LONE => lone += n,
                        K_LEAD => leads += n,
                        _ => {}
                    }
                }
            }
        }
    }
    eprintln!("wide {wide}, alone {lone}, leads {leads}");
    assert!(
        wide > 3000 && lone > 150 && leads > 100,
        "wide {wide}, alone {lone}, leads {leads}"
    );
}

#[test]
fn regularity_flags_match_a_full_scan() {
    let links = link_pool();
    let (mut regular, mut irregular) = (0, 0);
    for seed in 0..seeds(400) {
        let mut e = Rng::new(seed);
        let width = 2 + e.below(60) as usize;
        let rows = fuzzing::rows(&mut e, width, 8, Mix::Any, &links);
        // `check_codec` asserts the flags against `is_regular`.
        let (enc, _) = check_codec(&rows, width, &tiny_caps(&mut e));
        for l in &enc.lines {
            if l.irregular {
                irregular += 1;
            } else {
                regular += 1;
            }
        }
    }
    eprintln!("regular {regular}, irregular {irregular}");
    assert!(
        regular > 600 && irregular > 300,
        "regular {regular}, irregular {irregular}"
    );
}

/// A walk over row starts, one row at a time with [`Shape::next`].
fn starts_by_next(shape: &Shape, h: u64, w: u32, rows: usize) -> Vec<u64> {
    let mut out = vec![h];
    for _ in 0..rows {
        out.push(shape.next(*out.last().unwrap(), w));
    }
    out
}

#[test]
fn run_walks_agree_with_walking_one_row_at_a_time() {
    for seed in 0..seeds(300) {
        let mut e = Rng::new(seed);
        let mut shape = Shape::new(1 + e.below(50) as u32);
        for _ in 0..e.below(30) {
            let kind = *e.pick(&[K_NARROW, K_NARROW, K_WIDE, K_WIDE_LONE, K_LEAD]);
            shape.push_units(kind, 1 + e.below(12));
        }
        shape.n = shape.d;
        let w = 2 + e.below(20) as u32;
        let h = if e.chance(1, 2) {
            0
        } else {
            e.below(shape.d + 1)
        };
        let rows = (shape.d + 4) as usize;
        let starts = starts_by_next(&shape, h, w, rows);
        for (r, &s) in starts.iter().enumerate() {
            assert_eq!(
                shape.boundary(h, r as u64, w),
                s,
                "row {r} at {w} from {h}: {shape:?}"
            );
        }
        for x in h..shape.d + 3 {
            let i = starts.iter().position(|&s| s >= x).unwrap() as u64;
            assert_eq!(shape.rows_to(h, x, w), if x <= h { 0 } else { i });
            let j = starts.iter().rposition(|&s| s <= x).unwrap();
            assert_eq!(shape.row_of(h, x, w), (j as u64, starts[j]));
            let a = starts.iter().position(|&s| s > x).unwrap();
            assert_eq!(
                shape.first_start_after(h, Some(x), w),
                (a as u64, starts[a])
            );
        }
    }
}

// --------------------------------------------------------------- rewrap

/// `rows` in the history of a grid with one screen line, which holds a
/// marker, the cursor on it.
fn grid_holding(rows: &[Row<Cell>], width: usize) -> Grid<Cell> {
    let mut grid = Grid::<Cell>::new(1, width, rows.len() * 64 + 1024);
    for row in rows {
        grid[Line(0)] = row.clone();
        grid.scroll_up(&(Line(0)..Line(1)), 1);
    }
    grid[Line(0)][Column(0)] = cell('#');
    grid
}

fn history(grid: &Grid<Cell>) -> Vec<Row<Cell>> {
    let n = grid.history_size() as i32;
    (1..=n).rev().map(|i| grid[Line(-i)].clone()).collect()
}

/// `Grid::resize` of a grid holding `rows` from `w` to `c` columns, with
/// the view `offset` rows up: the history after, and the view's offset.
fn grid_resize(rows: &[Row<Cell>], w: usize, c: usize, offset: usize) -> (Vec<Row<Cell>>, usize) {
    let mut grid = grid_holding(rows, w);
    assert_eq!(history(&grid), rows);
    grid.display_offset = offset.min(grid.history_size());
    grid.resize(true, 1, c);
    assert_eq!(grid.columns(), c);
    assert_eq!(grid[Line(0)][Column(0)], cell('#'));
    (history(&grid), grid.display_offset)
}

/// The view moves by the attribution of the history rows below it: with
/// one screen line, rows whose buffer index `1 + t` (the `t`th newest) is
/// below `offset`.
fn expected_offset(attribution: &[i32], offset: usize, history: usize) -> usize {
    let below = offset.saturating_sub(1).min(attribution.len());
    let sum: i64 = attribution[attribution.len() - below..]
        .iter()
        .map(|&a| i64::from(a))
        .sum();
    ((offset as i64 + sum).max(0) as usize).min(history)
}

/// Check `reflow_ref` against `Grid::resize` for `rows` (whole lines) from
/// `w` to `c`, at several view offsets.
fn check_against_grid(rows: &[Row<Cell>], w: usize, c: usize) -> Vec<Row<Cell>> {
    let (want, attribution) = reflow_ref(rows.to_vec(), w, c);
    let n = rows.len();
    for offset in [0, 1, 2, n / 2, n, n + 1] {
        let (got, got_offset) = grid_resize(rows, w, c, offset);
        assert_eq!(got.len(), want.len(), "rows after {w} -> {c}");
        for (r, (a, b)) in got.iter().zip(&want).enumerate() {
            assert!(
                a == b,
                "row {r} after {w} -> {c}: grid {a:?} reference {b:?}"
            );
        }
        let offset = offset.min(n);
        assert_eq!(
            got_offset,
            expected_offset(&attribution, offset, got.len()),
            "offset {offset}, {w} -> {c}"
        );
    }
    want
}

/// Random regular lines and width sequences of 2 to 200 columns, both
/// directions: the rewrap (`step`, `materialize`, the attribution) against
/// `reflow_ref`, and `reflow_ref` against `Grid::resize`.
#[test]
fn rewrap_matches_the_reference_and_the_grid() {
    let links = link_pool();
    let (mut lines, mut narrowings, mut widenings) = (0, 0, 0);
    for seed in 0..seeds(500) {
        let mut e = Rng::new(seed);
        let w0 = 2 + e.below(199) as usize;
        let rows = printed_line(&mut e, w0, &links);
        if !is_regular(&rows, w0, true) {
            continue;
        }
        let (_, decoded) = check_codec(&rows, w0, &tiny_caps(&mut e));
        let widths: Vec<usize> = (0..1 + e.below(4))
            .map(|_| {
                if e.chance(1, 3) {
                    2 + e.below(12) as usize
                } else {
                    2 + e.below(199) as usize
                }
            })
            .collect();
        check_rewrap(&decoded[0], &rows, w0, &widths);
        // The same width sequence on the grid.
        let (mut current, mut w) = (rows.clone(), w0);
        for &c in &widths {
            if c == w {
                continue;
            }
            if c < w {
                narrowings += 1
            } else {
                widenings += 1
            }
            current = check_against_grid(&current, w, c);
            w = c;
        }
        lines += 1;
    }
    eprintln!("{lines} lines, {narrowings} narrowings, {widenings} widenings");
    assert!(
        lines > 150 && narrowings > 200 && widenings > 150,
        "{lines} lines, {narrowings} narrowings, {widenings} widenings"
    );
}

#[test]
fn materialized_rows_are_exactly_k_and_ranges_slice_them() {
    let links = link_pool();
    for seed in 0..seeds(200) {
        let mut e = Rng::new(seed);
        let w0 = 2 + e.below(80) as usize;
        let rows = printed_line(&mut e, w0, &links);
        if !is_regular(&rows, w0, true) {
            continue;
        }
        let line = &decode_all(&encode(&rows, w0, &Caps::PRODUCT))[0];
        let shape = line.shape(w0 as u32);
        let mut st = rewrap::written_state(&shape);
        let mut w = w0 as u32;
        for _ in 0..4 {
            let c = 2 + e.below(100) as u32;
            if c != w {
                st = rewrap::step_state(&shape, &st, w, c);
                w = c;
            }
            let mut all = Vec::new();
            rewrap::materialize(&shape, &line.written, &st, w, Flags::empty(), &mut all);
            assert_eq!(all.len() as u64, st.k);
            let a = e.below(st.k + 1);
            let b = a + e.below(st.k + 2 - a);
            let mut part = Vec::new();
            rewrap::materialize_rows(
                &shape,
                &line.written,
                0,
                &st,
                w,
                Flags::empty(),
                a..b,
                &mut part,
            );
            assert_eq!(part[..], all[a as usize..b.min(st.k) as usize]);
            // Evicting rows from the front leaves the rest as they were.
            let r = e.below(st.k);
            let trimmed = rewrap::trim_front(&shape, &st, w, r);
            let mut rest = Vec::new();
            rewrap::materialize(
                &shape,
                &line.written,
                &trimmed,
                w,
                Flags::empty(),
                &mut rest,
            );
            assert_eq!(rest[..], all[r as usize..], "trim {r} of {} at {w}", st.k);
            // And a trimmed line goes on rewrapping as the grid would.
            let c = 2 + e.below(100) as u32;
            if c != w {
                let next = rewrap::step_state(&shape, &trimmed, w, c);
                let (want, _) = reflow_ref(rest, w as usize, c as usize);
                let mut got = Vec::new();
                rewrap::materialize(&shape, &line.written, &next, c, Flags::empty(), &mut got);
                assert_eq!(got, want, "trimmed {r}, {w} -> {c}");
            }
        }
    }
}

#[test]
fn natural_lines_stay_natural_and_store_nothing() {
    let links = link_pool();
    let mut natural = 0;
    for seed in 0..seeds(200) {
        let mut e = Rng::new(seed);
        let w0 = 2 + e.below(120) as usize;
        let rows = printed_line(&mut e, w0, &links);
        if !is_regular(&rows, w0, true) {
            continue;
        }
        let line = &decode_all(&encode(&rows, w0, &Caps::PRODUCT))[0];
        let shape = line.shape(w0 as u32);
        let mut st = rewrap::written_state(&shape);
        if !rewrap::is_natural(&shape, &st, w0 as u32) || shape.d != shape.n {
            continue;
        }
        natural += 1;
        let mut w = w0 as u32;
        for _ in 0..3 {
            let c = 2 + e.below(150) as u32;
            if c == w {
                continue;
            }
            let leads_alive = c > w && (st.written || !st.alive.is_empty());
            st = rewrap::step_state(&shape, &st, w, c);
            if !leads_alive {
                assert!(rewrap::is_natural(&shape, &st, c), "{st:?} at {c}");
                assert_eq!(st, rewrap::natural(&shape, 0, c, false));
            }
            w = c;
        }
    }
    eprintln!("{natural} natural lines");
    assert!(natural > 40);
}

// --------------------------------------------------- the review's shapes

/// `lines` copies of a line, checked through the codec and the rewrap
/// against the grid holding all of them, at each width in turn.
fn check_shapes(lines: &[Vec<Row<Cell>>], w0: usize, widths: &[usize]) -> Vec<State> {
    let all: Vec<Row<Cell>> = lines.iter().flatten().cloned().collect();
    let (enc, decoded) = check_codec(&all, w0, &Caps::PRODUCT);
    assert!(enc.lines.iter().all(|l| l.complete && !l.irregular));
    let shapes: Vec<Shape> = decoded.iter().map(|d| d.shape(w0 as u32)).collect();
    let mut states: Vec<State> = shapes.iter().map(rewrap::written_state).collect();
    let mut grid = grid_holding(&all, w0);
    let mut w = w0;
    let check = |grid: &Grid<Cell>, states: &[State], w: usize| {
        let mut want = Vec::new();
        for ((shape, st), d) in shapes.iter().zip(states).zip(&decoded) {
            rewrap::materialize(shape, &d.written, st, w as u32, Flags::empty(), &mut want);
        }
        let got = history(grid);
        assert_eq!(got.len(), want.len(), "history rows at {w}");
        for (r, (a, b)) in got.iter().zip(&want).enumerate() {
            assert!(a == b, "row {r} at {w}: grid {a:?} cold {b:?}");
        }
    };
    check(&grid, &states, w);
    for &c in widths {
        // The view a few rows up, so the attribution moves it.
        let offset = 7;
        grid.display_offset = offset;
        let mut expected = offset as i64;
        let mut left = offset as u64 - 1;
        for (shape, st) in shapes.iter().zip(&states).rev() {
            let b = left.min(st.k);
            expected += rewrap::attribution_below(shape, st, w as u32, c as u32, b);
            left -= b;
        }
        grid.resize(true, 1, c);
        states = shapes
            .iter()
            .zip(&states)
            .map(|(s, st)| rewrap::step_state(s, st, w as u32, c as u32))
            .collect();
        w = c;
        check(&grid, &states, w);
        assert_eq!(
            grid.display_offset as i64,
            expected.min(grid.history_size() as i64),
            "view at {w}"
        );
    }
    states
}

fn stored(states: &[State], shape_w: &[(Shape, u32)]) -> usize {
    states
        .iter()
        .zip(shape_w)
        .filter(|(st, (s, w))| !rewrap::is_natural(s, st, *w))
        .count()
}

#[test]
fn padded_lines_narrow_and_widen_as_the_grid() {
    // 100 characters padded with typed spaces to 150 cells, 200 -> 100.
    let pen = Pen::default();
    let text = |i: usize| format!("{:0>9} {}", i, "x".repeat(90));
    let lines: Vec<Vec<Row<Cell>>> = (0..20)
        .map(|i| print_text(200, &pen, &format!("{:<150}", text(i))))
        .collect();
    let states = check_shapes(&lines, 200, &[100]);
    assert!(states.iter().all(|st| st.l != ALL), "the cut is kept");
    // 130 cells at 100 columns, 100 -> 120.
    let lines: Vec<Vec<Row<Cell>>> = (0..20)
        .map(|i| print_text(100, &pen, &format!("{:<130}", text(i))))
        .collect();
    let states = check_shapes(&lines, 100, &[120]);
    assert!(states.iter().all(|st| st.l != ALL));
}

#[test]
fn erased_continuation_rows_rewrap_as_the_grid() {
    let pen = Pen::default();
    let line = |i: usize| {
        let mut rows = print_text(200, &pen, &format!("{:0>9} {}", i, "y".repeat(200)));
        rows[1].reset(&Cell::default());
        rows
    };
    let lines: Vec<Vec<Row<Cell>>> = (0..20).map(line).collect();
    // No resize: the blank row is kept, so each line stores its `k`.
    let states = check_shapes(&lines, 200, &[]);
    let shapes: Vec<(Shape, u32)> = decode_all(&encode(&lines.concat(), 200, &Caps::PRODUCT))
        .iter()
        .map(|d| (d.shape(200), 200))
        .collect();
    assert_eq!(stored(&states, &shapes), 20);
    check_shapes(&lines, 200, &[100]);
    let states = check_shapes(&lines, 200, &[250, 100]);
    let at_100: Vec<(Shape, u32)> = shapes.iter().map(|(s, _)| (s.clone(), 100)).collect();
    assert_eq!(
        stored(&states, &at_100),
        0,
        "the widening merged the blank rows away"
    );
}

#[test]
fn deccara_on_a_wide_cell_alone_rewraps_as_the_grid() {
    let pen = Pen::default();
    let line = |i: usize| {
        let mut rows = print_text(200, &pen, &format!("{:0>9} {}", i, "\u{754c}".repeat(80)));
        rows[0][Column(10)].flags.insert(Flags::BOLD);
        rows
    };
    let lines: Vec<Vec<Row<Cell>>> = (0..20).map(line).collect();
    let decoded = decode_all(&encode(&lines.concat(), 200, &Caps::PRODUCT));
    let lone: u32 = decoded[0].maps[0]
        .iter()
        .filter(|(t, _)| codec::tag_kind(*t) == K_WIDE_LONE)
        .map(|e| e.1)
        .sum();
    assert_eq!(lone, 1);
    check_shapes(&lines, 200, &[50]);
    check_shapes(&lines, 200, &[50, 201, 7, 200]);
}

// ------------------------------------------------- what the model found

/// A narrowing rebuilds the last old row from the first new row start past
/// `p - c`, not from the row holding `p`: here they differ, and the row
/// holding `p` would keep a typed space that the grid cuts.
#[test]
fn narrowing_starts_from_the_first_new_row_past_p_minus_c() {
    let pen = Pen::default();
    let wide = "\u{754c}";
    let rows = print_text(4, &pen, &format!("{}  ", wide.repeat(5)));
    assert_eq!(rows.len(), 3);
    let line = &decode_all(&encode(&rows, 4, &Caps::PRODUCT))[0];
    let shape = line.shape(4);
    let st = rewrap::written_state(&shape);
    let p = shape.boundary(0, st.k - 1, 4);
    assert_eq!(p, 8);
    assert_ne!(
        shape.first_start_after(0, p.checked_sub(3), 3).1,
        shape.row_of(0, p, 3).1
    );
    check_rewrap(line, &rows, 4, &[3]);
    let want = check_against_grid(&rows, 4, 3);
    assert_eq!(
        want[4][Column(2)],
        Cell::default(),
        "the typed space is cut"
    );
}

/// A widening keeps a printed leading spacer, with its attributes, where a
/// pulled row ends exactly on it.
#[test]
fn a_printed_leading_spacer_survives_a_widening() {
    let pen = Pen {
        bg: Color::Indexed(3),
        ..Pen::default()
    };
    let mut found = 0;
    for w0 in 3..12 {
        for c in w0 + 1..2 * w0 + 2 {
            for prefix in 0..w0 {
                let text = format!("{}{}", "a".repeat(prefix), "\u{754c}".repeat(2 * w0));
                let rows = print_text(w0, &pen, &text);
                let line = &decode_all(&encode(&rows, w0, &Caps::PRODUCT))[0];
                let shape = line.shape(w0 as u32);
                let st =
                    rewrap::step_state(&shape, &rewrap::written_state(&shape), w0 as u32, c as u32);
                if st.alive.is_empty() {
                    continue;
                }
                found += 1;
                check_rewrap(line, &rows, w0, &[c, 2 + c % 5, c]);
                let want = check_against_grid(&rows, w0, c);
                // The kept spacer has the pen's background, not a fresh one's.
                let kept = want
                    .iter()
                    .filter(|r| {
                        r[Column(c - 1)]
                            .flags
                            .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                    })
                    .any(|r| r[Column(c - 1)].bg == Color::Indexed(3));
                assert!(kept);
            }
        }
    }
    eprintln!("{found} cases kept a spacer");
    assert!(found > 20, "{found} cases kept a spacer");
}

/// A widening that stops a pull just before a printed leading spacer keeps
/// that old row as a one-cell remainder and drops the next one: the
/// attribution follows the pull loop, not the row boundaries.
#[test]
fn the_attribution_follows_the_pull_loop() {
    let rows = print_text(4, &Pen::default(), "aaaabcd\u{754c}ef");
    assert_eq!(rows.len(), 3);
    assert!(
        rows[1][Column(3)]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER)
    );
    let line = &decode_all(&encode(&rows, 4, &Caps::PRODUCT))[0];
    let shape = line.shape(4);
    let (next, attribution) = rewrap::step(&shape, &rewrap::written_state(&shape), 4, 7);
    assert_eq!(next.k, 2);
    assert_eq!(attribution, vec![0, 0, -1]);
    check_rewrap(line, &rows, 4, &[7]);
    check_against_grid(&rows, 4, 7);
}

/// DCH on a wrapped row moves its `WRAPLINE` off the last column. The line
/// is irregular; the grid's reflow merges it with the next, and the
/// reference loop does the same.
#[test]
fn stray_wrap_flags_make_a_line_irregular_and_the_reference_merges_it() {
    let width = 6;
    let mut rows = print_text(width, &Pen::default(), "abcdefghij");
    rows.extend(print_text(width, &Pen::default(), "next"));
    // DCH at column 1 of the first row.
    for col in 1..width - 1 {
        let next = rows[0][Column(col + 1)].clone();
        rows[0][Column(col)] = next;
    }
    rows[0][Column(width - 1)] = Cell::default();
    assert!(rows[0][Column(width - 2)].flags.contains(Flags::WRAPLINE));
    let (enc, _) = check_codec(&rows, width, &Caps::PRODUCT);
    assert!(enc.lines[0].irregular);
    for c in [2, 3, 4, 5, 7, 9, 12] {
        check_against_grid(&rows, width, c);
    }
}

// -------------------------------------------------- 64-bit line positions

/// A line far past `u32::MAX` cells, built from runs: `pre` narrow cells,
/// `pairs` wide characters with their spacers, `post` narrow cells, in
/// records of at most `u32::MAX` cells, written at `w0`.
fn huge_line(pre: u64, pairs: u64, post: u64, w0: u32) -> Shape {
    let mut shape = Shape::new(w0);
    let mut push = |kind: u8, mut units: u64, cont: bool| {
        let per = if kind == K_WIDE { 2 } else { 1 };
        while units > 0 {
            let take = units.min(u64::from(u32::MAX) / per / u64::from(w0) * u64::from(w0) / per);
            units -= take;
            let rec = RecMeta {
                cont: cont || units > 0,
                trivial: false,
                units: take as u32,
                cells: (take * per) as u32,
                map: 0..1,
                ..RecMeta::default()
            };
            shape.push_record(&rec, &[(kind << 5 | 1, take as u32)]);
        }
    };
    // Records split where the caps would, at row boundaries; the last one
    // ends the line.
    push(K_NARROW, pre, true);
    push(K_WIDE, pairs, true);
    push(K_NARROW, post, false);
    shape
}

/// Row starts of the huge line at width `w`, by arithmetic away from the
/// wide run and one row at a time near it: `(rows that cover [0, x), the
/// start of row r)` for checks.
struct Arith {
    pre: u64,
    pairs: u64,
    w: u64,
}

impl Arith {
    fn is_wide(&self, x: u64) -> bool {
        x >= self.pre && x < self.pre + 2 * self.pairs && (x - self.pre) % 2 == 0
    }

    /// Row starts from 0: the first few by `pos + w`, then each one checked
    /// against the wide run.
    fn starts_until(&self, x: u64) -> Vec<(u64, u64)> {
        // Rows before the run are all `w` long: jump to the last start
        // whose row ends before the run's first cell could matter.
        let mut out = Vec::new();
        let before = self.pre.saturating_sub(self.w) / self.w;
        let (mut i, mut s) = (before, before * self.w);
        out.push((i, s));
        while s < x {
            let last = s + self.w - 1;
            s = if self.is_wide(last) { last } else { s + self.w };
            i += 1;
            if s > self.pre + 2 * self.pairs + self.w {
                // Past the run: arithmetic again.
                let left = x.saturating_sub(s);
                let more = left.div_ceil(self.w);
                out.push((i, s));
                i += more;
                s += more * self.w;
                out.push((i, s));
                return out;
            }
            out.push((i, s));
        }
        out
    }

    fn rows_to(&self, x: u64) -> u64 {
        let starts = self.starts_until(x);
        starts
            .iter()
            .find(|&&(_, s)| s >= x)
            .map(|&(i, _)| i)
            .unwrap()
    }
}

#[test]
fn line_positions_and_row_counts_cross_u32_max() {
    let (pre, pairs, post, w0) = (5_000_000_123u64, 1_000, 4_321_000_007u64, 500u32);
    let shape = huge_line(pre, pairs, post, w0);
    let n = pre + 2 * pairs + post;
    assert_eq!(shape.d, n);
    assert!(shape.d > 2 * u64::from(u32::MAX));
    assert_eq!(shape.wide_runs().len(), 1);
    assert_eq!(shape.k0, n.div_ceil(u64::from(w0)));
    for w in [2u32, 3, 7, 499, 500, 501, 1000, 65_535] {
        let a = Arith {
            pre,
            pairs,
            w: u64::from(w),
        };
        // `next` at the run's edges.
        for pos in [
            pre - u64::from(w),
            pre - u64::from(w) + 1,
            pre,
            pre + 1,
            pre + 2 * pairs - 1,
        ] {
            let end = pos + u64::from(w);
            let want = if a.is_wide(end - 1) { end - 1 } else { end };
            assert_eq!(rewrap::next(&shape, pos, w), want, "next({pos}, {w})");
        }
        // The natural row count, and row starts past `u32::MAX`.
        let rows = a.rows_to(n);
        assert_eq!(rewrap::rows_nat(&shape, 0, w), rows, "rows at {w}");
        if w == 2 {
            assert!(rows > u64::from(u32::MAX), "row counts pass u32::MAX too");
        }
        for (i, s) in a.starts_until(pre + 2 * pairs + 2 * u64::from(w)) {
            assert_eq!(shape.boundary(0, i, w), s, "start of row {i} at {w}");
        }
    }
    // A column change each way, from the written state.
    let st = rewrap::written_state(&shape);
    for c in [2u32, 3, 499, 501, 1000] {
        let next = rewrap::step_state(&shape, &st, w0, c);
        let a = Arith {
            pre,
            pairs,
            w: u64::from(c),
        };
        assert_eq!(next.k, a.rows_to(n), "rows after {w0} -> {c}");
        assert_eq!(next.l, ALL);
        assert!(rewrap::is_natural(&shape, &next, c));
        // Everything below the view moves by the change in rows.
        assert_eq!(
            rewrap::attribution_below(&shape, &st, w0, c, st.k),
            next.k as i64 - st.k as i64
        );
    }
    // Evicting more than `u32::MAX` cells from the front.
    let r = 9_000_000u64;
    let trimmed = rewrap::trim_front(&shape, &st, w0, r);
    assert_eq!(trimmed.h, r * u64::from(w0));
    assert!(trimmed.h > u64::from(u32::MAX));
    assert_eq!(trimmed.k, st.k - r);
    let next = rewrap::step_state(&shape, &trimmed, w0, 3);
    assert_eq!(
        next.k,
        Arith {
            pre: pre - trimmed.h,
            pairs,
            w: 3
        }
        .rows_to(n - trimmed.h)
    );
    // And through the wide run: rows of 499 there.
    let into = (pre / u64::from(w0)) + 1;
    let past = rewrap::trim_front(&shape, &st, w0, into);
    assert_eq!(past.h, shape.boundary(0, into, w0));
    assert_eq!(rewrap::rows_nat(&shape, past.h, w0), st.k - into);
}

// ------------------------------------------------------------------ speed

/// The encoder on the print path: a 100-character ASCII line at most 300 ns
/// (release, the reference Linux host), sealing included. Rows are C31's
/// filler: a 9-digit counter and 90 characters from a 97-line cycle, in a
/// 200-column row.
#[test]
#[ignore = "a timing; run with --release"]
fn cold_encode_speed() {
    const WIDTH: usize = 200;
    const LINES: usize = 1_000_000;
    const CYCLE: usize = 4096;
    let words = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna";
    let rows: Vec<Row<Cell>> = (0..CYCLE)
        .map(|i| {
            let text = format!("{:09} {}", i, &words.repeat(2)[(i % 97)..(i % 97) + 90]);
            print_text(WIDTH, &Pen::default(), &text).remove(0)
        })
        .collect();
    assert!(rows.iter().all(|r| r.occ == 100));
    let caps = Caps::PRODUCT;
    let mut best = f64::MAX;
    let mut best_seal = 0.0;
    for _ in 0..5 {
        let mut b = BlockBuilder::new(WIDTH);
        let mut blocks = 0usize;
        let mut bytes = 0usize;
        let mut sealing = std::time::Duration::ZERO;
        let start = Instant::now();
        for i in 0..LINES {
            let row = &rows[i % CYCLE];
            b.begin_line();
            b.begin_record();
            b.push_cells(&row[..], row.occ, false);
            b.end_record(false, 0);
            if b.full(&caps) {
                let t = Instant::now();
                let block = std::mem::replace(&mut b, BlockBuilder::new(WIDTH)).seal();
                sealing += t.elapsed();
                bytes += block.frame_bytes();
                blocks += 1;
            }
        }
        let ns = start.elapsed().as_nanos() as f64 / LINES as f64;
        let seal_ns = sealing.as_nanos() as f64 / LINES as f64;
        eprintln!(
            "cold_encode_speed: {ns:.1} ns per line ({seal_ns:.1} sealing), {blocks} blocks, {:.2} B per line",
            bytes as f64 / LINES as f64
        );
        if ns < best {
            best = ns;
            best_seal = seal_ns;
        }
    }
    eprintln!("cold_encode_speed: best {best:.1} ns per line ({best_seal:.1} sealing)");
    if !cfg!(debug_assertions) {
        assert!(best <= 300.0, "{best:.1} ns per line");
    }
}
