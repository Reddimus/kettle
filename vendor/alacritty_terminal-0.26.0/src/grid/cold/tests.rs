//! Tests for the cold-line codec, shapes and rewrap: round trips, layout
//! and regularity against scans, the rewrap against the grid's reflow loop
//! and against `Grid::resize` itself, line shapes that need care, defects
//! the design's differential model found, and lines past `u32::MAX` cells.

use std::sync::Arc;
use std::time::Instant;

use std::cmp::{max, min};

use crate::grid::{Dimensions, Grid, GridCell, Row};
use crate::index::{Boundary, Column, Line, Point};
use crate::term::cell::{Cell, CellExtra, Flags, Hyperlink};
use crate::vte::ansi::{Color, NamedColor, Rgb};

use super::codec::{
    self, BlockBuilder, Caps, K_LEAD, K_NARROW, K_WIDE, K_WIDE_LONE, MAX_BLOCK_CELLS,
    MAX_BLOCK_RECORDS, MAX_FRAME_BYTES, RecMeta,
};
use super::fuzzing::{
    self, Entropy, Mix, Pen, Rng, check_codec, check_rewrap, decode_all, encode, is_regular,
    link_pool, print_text, printed_line, rows_of,
};
use super::reference::{reflow_ref, reflow_ref_open};
use super::rewrap::{self, ALL, State};
use super::shape::{LeadRun, Shape, WideRun};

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
        block_layout: 1 + e.below(2048) as usize,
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

/// `peek_all` also reads the open record, as a segment that goes on, and
/// `peek_layout` gives the same layout; both match what the sealed block
/// says once the record closes the same way.
#[test]
fn the_open_record_reads_back_with_peek_all() {
    let width = 8;
    let rows = print_text(width, &Pen::default(), "a line that wraps over three rows");
    let mut b = BlockBuilder::new(width);
    b.begin_line();
    b.begin_record();
    for row in &rows[..2] {
        b.push_cells(&row[..], row.occ, true);
    }
    let peek = b.peek_all();
    let links: Vec<Option<Hyperlink>> = b.links().iter().cloned().map(Some).collect();
    let decoded = codec::decode_block_with(&peek, &links).unwrap();
    assert_eq!(decoded.layout, b.peek_layout().unwrap());
    assert_eq!(decoded.layout.recs.len(), 1);
    assert!(decoded.layout.recs[0].cont);
    let written: Vec<Cell> = rows[..2].iter().flat_map(|r| r[..].to_vec()).collect();
    let mut expected = written.clone();
    expected[width - 1].flags.remove(Flags::WRAPLINE);
    expected[2 * width - 1].flags.remove(Flags::WRAPLINE);
    assert_eq!(decoded.record(0), &expected[..]);

    b.end_record(true, 0);
    let mut sealed = b.seal();
    let links: Vec<Option<Hyperlink>> = sealed.take_links().into_iter().map(Some).collect();
    let sealed = codec::decode_block_with(&sealed, &links).unwrap();
    assert_eq!(sealed.layout, decoded.layout);
    assert_eq!(sealed.cells, decoded.cells);
}

/// A link table kept beside its block: a dropped entry decodes the cells
/// that held it without a link, and the others keep their allocations.
#[test]
fn a_link_table_kept_beside_the_block_drops_entries() {
    let width = 6;
    let pool = link_pool();
    let mut rows = Vec::new();
    // Two links of separate allocations.
    for (i, link) in [&pool[0], &pool[3]].into_iter().enumerate() {
        let mut linked = Cell::default();
        linked.set_hyperlink(Some(link.clone()));
        let pen = Pen {
            extra: linked.extra,
            ..Pen::default()
        };
        rows.extend(print_text(width, &pen, if i == 0 { "one" } else { "two" }));
    }
    let mut b = BlockBuilder::new(width);
    for row in &rows {
        b.begin_line();
        b.begin_record();
        b.push_cells(&row[..], row.occ, false);
        assert!(b.row_linked());
        let alloc = row[Column(0)].hyperlink().unwrap().allocation();
        assert!(b.link_index(alloc).is_some());
        b.end_record(false, 0);
        assert_eq!(b.record_links(), &[b.link_index(alloc).unwrap()]);
    }
    let carry = b.line_carry();
    assert_eq!(codec::LineCarry::new(carry.irregular(), false), carry);
    let mut block = b.seal();
    let mut links: Vec<Option<Hyperlink>> = block.take_links().into_iter().map(Some).collect();
    assert!(block.links().is_empty());
    links[0] = None;
    let decoded = codec::decode_block_with(&block, &links).unwrap();
    assert!(decoded.record(0)[0].hyperlink().is_none());
    assert_eq!(decoded.record(0)[0].c, 'o');
    let kept = decoded.record(1)[0].hyperlink().unwrap();
    assert_eq!(kept.allocation(), links[1].as_ref().unwrap().allocation());
}

/// A line's last row given as the cells a compact history row stores
/// encodes exactly as the whole row: every cell past them is default.
/// Rows are compacted, partly rewritten, and compacted again, with wide
/// characters and leading spacers at the compacted edge.
#[test]
fn a_compact_last_row_encodes_as_the_whole_row() {
    let mut e = Rng::new(0xc0);
    let pool = link_pool();
    let mut compacted = 0;
    let seeds = seeds(400);
    for _ in 0..seeds {
        let width = 2 + e.below(30) as usize;
        let lines = 1 + e.below(6) as usize;
        let mut rows = fuzzing::rows(&mut e, width, lines, Mix::Any, &pool);
        // Rows that end in a wide character and its spacer, or a leading
        // spacer, right before their blank end.
        if width >= 4 {
            let mut edge = print_text(width, &Pen::default(), "a\u{754c}");
            rows.append(&mut edge);
            let mut lead: Row<Cell> = Row::new(width);
            lead[Column(1)]
                .flags
                .insert(Flags::LEADING_WIDE_CHAR_SPACER);
            rows.push(lead);
        }
        let (mut full, mut compact) = (BlockBuilder::new(width), BlockBuilder::new(width));
        let mut open = false;
        let mut rec_rows = 0u32;
        for row in &mut rows {
            let wraps = row[Column(width - 1)].flags.contains(Flags::WRAPLINE);
            let mut stored = row.clone();
            stored.compact();
            if e.chance(1, 2) {
                // Rewrite a cell (not a wrapping row's last) in both, and
                // compact the stored copy again.
                let last = if wraps { width - 1 } else { width };
                let column = Column(e.below(last as u64) as usize);
                let cell = if e.chance(1, 2) {
                    Cell::default()
                } else {
                    cell('r')
                };
                row[column] = cell.clone();
                stored[column] = cell;
                stored.compact();
            }
            assert!(
                !wraps || !stored.is_compact(),
                "a row that wraps is never compact"
            );
            compacted += usize::from(stored.is_compact());
            rec_rows += 1;
            for (b, cells, occ) in [
                (&mut full, &row[..], row.occ),
                (&mut compact, stored.stored(), stored.occ),
            ] {
                if !open {
                    b.begin_line();
                    b.begin_record();
                }
                b.push_cells(cells, occ, wraps);
                if !wraps {
                    let rows = (b.rec_cells() as u32).div_ceil(width as u32).max(1);
                    b.end_record(false, rec_rows.saturating_sub(rows));
                }
            }
            if !wraps {
                rec_rows = 0;
            }
            open = wraps;
        }
        if open {
            full.end_record(true, 0);
            compact.end_record(true, 0);
        }
        assert_eq!(full.peek_layout(), compact.peek_layout());
        let decode = |b: &BlockBuilder| {
            let links: Vec<Option<Hyperlink>> = b.links().iter().cloned().map(Some).collect();
            codec::decode_block_with(&b.peek_all(), &links).expect("decodes")
        };
        let (a, b) = (decode(&full), decode(&compact));
        assert_eq!(a.cells, b.cells);
        assert_eq!(full.text_len(), compact.text_len());
        assert_eq!(full.irregular(), compact.irregular());
    }
    assert!(compacted as u64 >= seeds, "only {compacted} compact rows");
}

/// Stray spacers store no text, so a row of them grows only the cell map:
/// the layout cap seals such a block long before the text cap, every block
/// decodes, and a layout frame past the decoder's bound is refused before
/// it is unpacked.
#[test]
fn the_layout_cap_seals_blocks_of_stray_spacers() {
    let width = 200;
    let mut row: Row<Cell> = Row::new(width);
    for i in 0..width {
        if i % 2 == 0 {
            row[Column(i)].flags.insert(Flags::WIDE_CHAR_SPACER);
        } else {
            row[Column(i)] = cell('x');
        }
    }
    let caps = Caps::PRODUCT;
    let mut b = BlockBuilder::new(width);
    let mut sealed = 0;
    for _ in 0..1000 {
        b.begin_line();
        b.begin_record();
        b.push_cells(&row[..], width, false);
        b.end_record(false, 0);
        if b.full(&caps) {
            assert!(b.layout_len() >= caps.block_layout);
            assert!(
                b.text_len() < caps.block_text,
                "{} bytes of text",
                b.text_len()
            );
            let full = std::mem::replace(&mut b, BlockBuilder::new(width));
            let block = full.seal();
            assert!(codec::decode_block(&block).is_some());
            sealed += 1;
        }
    }
    assert!(sealed >= 2, "{sealed} blocks sealed");

    let big = codec::MAX_LAYOUT_BYTES as u32 + 1;
    let block = codec::Block::from_parts(
        8,
        1,
        [
            (0, Vec::new(), false),
            (big, vec![0; 16], true),
            (0, Vec::new(), false),
        ],
        Vec::new(),
    );
    assert!(codec::parse_layout(&block, &mut Vec::new()).is_none());
    assert!(codec::decode_block(&block).is_none());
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
        [
            text.clone(),
            layout.clone(),
            (table.len() as u32, table, false),
        ],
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
    let red = Pen {
        fg: Color::Named(NamedColor::Red),
        ..Pen::default()
    };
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
    // The grid as it was before the cold store: the reference.
    let new = || Grid::<Cell>::new(1, width, rows.len() * 64 + 1024);
    let mut grid = crate::grid::with_cold_config(None, new);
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
        let below = offset.saturating_sub(usize::from(c > w));
        let delta = fuzzing::attribution_below(&attribution, below as u64);
        assert_eq!(
            got_offset,
            (offset as i64 + delta).min(got.len() as i64) as usize,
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
                st = rewrap::step(&shape, &st, w, c);
                w = c;
            }
            let all = rows_of(&shape, &line.written, &st, w, false);
            assert_eq!(all.len() as u64, st.k);
            let a = e.below(st.k + 1);
            let b = a + e.below(st.k + 2 - a);
            // A slice, from written cells that start at the slice's first
            // row (`materialize_from`), one row at a time.
            let base = if st.written {
                shape.written_pos(st.h) + a * u64::from(w)
            } else {
                shape.written_pos(shape.boundary(st.h, a, w))
            };
            let mut part = Vec::new();
            rewrap::materialize_from(
                &shape,
                &line.written[(base as usize).min(line.written.len())..],
                base,
                &st,
                w,
                false,
                Flags::empty(),
                a,
                (b - a) as u32,
                &mut |r| part.push(r),
            );
            assert_eq!(part[..], all[a as usize..b.min(st.k) as usize]);
            // Evicting rows from the front leaves the rest as they were.
            let r = e.below(st.k);
            let trimmed = rewrap::trim_front(&shape, &st, w, r);
            let rest = rows_of(&shape, &line.written, &trimmed, w, false);
            assert_eq!(rest[..], all[r as usize..], "trim {r} of {} at {w}", st.k);
            // And a trimmed line goes on rewrapping as the grid would.
            let c = 2 + e.below(100) as u32;
            if c != w {
                let next = rewrap::step(&shape, &trimmed, w, c);
                let (want, _) = reflow_ref(rest, w as usize, c as usize);
                let got = rows_of(&shape, &line.written, &next, c, false);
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
            st = rewrap::step(&shape, &st, w, c);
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

// ----------------------------------------------- shapes that need care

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
            want.extend(rows_of(shape, &d.written, st, w as u32, false));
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
        let offset = 7.min(grid.history_size());
        grid.display_offset = offset;
        let mut expected = offset as i64;
        let mut left = offset.saturating_sub(usize::from(c > w)) as u64;
        for (shape, st) in shapes.iter().zip(&states).rev() {
            let b = left.min(st.k);
            expected += rewrap::offset_delta(shape, st, w as u32, c as u32, false, b);
            left -= b;
        }
        grid.resize(true, 1, c);
        states = shapes
            .iter()
            .zip(&states)
            .map(|(s, st)| rewrap::step(s, st, w as u32, c as u32))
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
                let st = rewrap::step(&shape, &rewrap::written_state(&shape), w0 as u32, c as u32);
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
    let st = rewrap::written_state(&shape);
    let next = rewrap::step(&shape, &st, 4, 7);
    assert_eq!(next.k, 2);
    let (_, attribution) = reflow_ref(rows.clone(), 4, 7);
    assert_eq!(attribution, vec![0, 0, -1]);
    // The row dropped is the last, not the second, which the pull stopped
    // before its spacer.
    assert_eq!(rewrap::offset_delta(&shape, &st, 4, 7, false, 1), -1);
    assert_eq!(rewrap::offset_delta(&shape, &st, 4, 7, false, 2), -1);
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

// ------------------------------------------------------------ open lines

/// A column count from 2 to 200, small ones often.
fn width(e: &mut Rng) -> usize {
    if e.chance(1, 2) {
        2 + e.below(12) as usize
    } else {
        2 + e.below(199) as usize
    }
}

/// A printed regular line of at least two rows at `w`, and where to cut
/// it: the rows before the cut are an open line's cold part. Half the time
/// the cut follows a row that ends with a leading spacer, when one does.
fn open_line(e: &mut Rng, w: usize, links: &[Hyperlink]) -> Option<(Vec<Row<Cell>>, usize)> {
    for _ in 0..8 {
        let rows = if e.chance(1, 3) {
            // Wide characters after a prefix, so rows end with spacers.
            let text = format!(
                "{}{}",
                "a".repeat(e.below(w as u64) as usize),
                "\u{754c}".repeat(1 + e.below(3 * w as u64) as usize)
            );
            print_text(w, &Pen::random(e, links), &text)
        } else {
            printed_line(e, w, links)
        };
        if rows.len() < 2 {
            continue;
        }
        let ends_lead = |r: &Row<Cell>| {
            r[Column(w - 1)]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        };
        let leads: Vec<usize> = (1..rows.len())
            .filter(|&k| ends_lead(&rows[k - 1]))
            .collect();
        let k = if !leads.is_empty() && e.chance(1, 2) {
            *e.pick(&leads)
        } else {
            1 + e.below(rows.len() as u64 - 1) as usize
        };
        if is_regular(&rows[..k], w, false) {
            return Some((rows, k));
        }
    }
    None
}

#[test]
fn open_lines_step_as_the_reference_loop() {
    let links = link_pool();
    let mut seen = fuzzing::OpenSeen::default();
    let (mut lines, mut lead_ends) = (0, 0);
    for seed in 0..seeds(800) {
        let mut e = Rng::new(seed);
        let w0 = width(&mut e);
        let Some((rows, k)) = open_line(&mut e, w0, &links) else {
            continue;
        };
        let cold = &rows[..k];
        let (enc, decoded) = check_codec(cold, w0, &tiny_caps(&mut e));
        assert!(!enc.lines[0].complete && !enc.lines[0].irregular);
        let shape = decoded[0].shape(w0 as u32);
        let lead = cold[k - 1][Column(w0 - 1)]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER);
        assert_eq!(
            shape.lead_end(),
            lead,
            "the shape knows the cold part ends with a spacer"
        );
        if lead {
            assert!(shape.is_wide(shape.d), "the first hot cell is wide");
            lead_ends += 1;
        }
        let widths: Vec<usize> = (0..1 + e.below(4)).map(|_| width(&mut e)).collect();
        let s = fuzzing::check_open(&decoded[0], cold, w0, &widths);
        seen.steps += s.steps;
        seen.cells += s.cells;
        seen.spacers += s.spacers;
        seen.none += s.none;
        seen.emptied += s.emptied;
        lines += 1;
    }
    eprintln!("{lines} open lines, {lead_ends} ending with a spacer: {seen:?}");
    assert!(
        lines > 500 && lead_ends > 150 && seen.cells > 400 && seen.none > 60 && seen.emptied > 200,
        "{lines} open lines, {lead_ends} ending with a spacer: {seen:?}"
    );
}

/// The lone spacer: every widening of an open line whose last cold row ends
/// with a spacer, over a sweep of widths and prefixes. Where a pull takes
/// all of that row but its spacer, the carry is the spacer alone.
#[test]
fn a_pull_that_leaves_the_spacer_carries_it_alone() {
    let pen = Pen {
        bg: Color::Indexed(5),
        ..Pen::default()
    };
    let (mut spacers, mut kept, mut grid_spacers) = (0, 0, 0);
    for w0 in 2..14 {
        for prefix in 0..w0 {
            let text = format!("{}{}", "a".repeat(prefix), "\u{754c}".repeat(3 * w0));
            let rows = print_text(w0, &pen, &text);
            for k in 1..rows.len() {
                if !rows[k - 1][Column(w0 - 1)]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let line = &decode_all(&encode(&rows[..k], w0, &Caps::PRODUCT))[0];
                let shape = line.shape(w0 as u32);
                let mut st = rewrap::written_state(&shape);
                st.k = shape.k0;
                for c in w0 + 1..3 * w0 + 2 {
                    let (next, carry) = rewrap::step_open(&shape, &st, w0 as u32, c as u32);
                    if carry == rewrap::Carry::Spacer {
                        spacers += 1;
                    }
                    if next.alive.contains(shape.d) {
                        // The pull took the spacer too: the row ends with
                        // it, attributes and all.
                        kept += 1;
                    }
                    fuzzing::check_open(line, &rows[..k], w0, &[c]);
                    let cold = Cold::Lines {
                        closed: 0,
                        open: k,
                        whole: rows.len(),
                        promoted: c % 2 == 1,
                    };
                    let scene = Scene::of(rows.clone(), 1 + c % 3);
                    grid_spacers += check_resizes(&scene, cold, &[c]).spacers;
                }
            }
        }
    }
    eprintln!(
        "{spacers} lone spacers ({grid_spacers} against the grid), {kept} spacers kept at the cold end"
    );
    assert!(
        spacers > 100 && grid_spacers > 100 && kept > 100,
        "{spacers} lone spacers ({grid_spacers} against the grid), {kept} kept"
    );
}

/// The two open-line cases of design section 5.3, by hand.
#[test]
fn open_line_cases_by_hand() {
    // Four columns: "abcd", "efg" and a spacer, then the hot row "界hi".
    let pen = Pen {
        bg: Color::Indexed(2),
        ..Pen::default()
    };
    let rows = print_text(4, &pen, "abcdefg\u{754c}hi");
    assert_eq!(rows.len(), 3);
    let line = &decode_all(&encode(&rows[..2], 4, &Caps::PRODUCT))[0];
    let shape = line.shape(4);
    assert!(shape.lead_end() && shape.is_wide(7) && shape.d == 7);
    let mut st = rewrap::written_state(&shape);
    st.k = shape.k0;
    assert_eq!(st.k, 2);
    // Narrowing to 3: "abc", "def" stay cold, and "g" is buffered for the
    // hot row. Without the wide cell at 7 the old rows would end at 8, and
    // a blank would be carried before the wide character.
    let (next, carry) = rewrap::step_open(&shape, &st, 4, 3);
    assert_eq!((next.k, next.l), (2, 6));
    assert_eq!(carry, rewrap::Carry::Cells(6..7));
    // Widening to 7: the pull takes "efg" but not the spacer, which stays
    // behind as a row that the hot row is pulled into.
    let (next, carry) = rewrap::step_open(&shape, &st, 4, 7);
    assert_eq!(next.k, 1);
    assert_eq!(carry, rewrap::Carry::Spacer);
    // Widening to 8: the pull takes the spacer too, with its colour.
    let (next, carry) = rewrap::step_open(&shape, &st, 4, 8);
    assert_eq!((next.k, carry), (1, rewrap::Carry::None));
    let cold = rows_of(&shape, &line.written, &next, 8, true);
    assert_eq!(cold[0][Column(7)].bg, Color::Indexed(2));
    for c in [2, 3, 5, 6, 7, 8, 9] {
        fuzzing::check_open(line, &rows[..2], 4, &[c]);
        let cold = Cold::Lines {
            closed: 0,
            open: 2,
            whole: 3,
            promoted: c % 2 == 0,
        };
        check_resizes(&Scene::of(rows.clone(), 1), cold, &[c, 4]);
    }
}

/// The grid's column reflow over the rows a hot ring holds, ported from
/// `grid/resize.rs` (`grow_columns` and `shrink_columns`, with reflow) and
/// started where the cold pass stopped: the hot pass of design section
/// 5.5. It takes the cold pass's carry, and counts the cold rows above it
/// (`rows_above`) where the grid's loop counts rows to fill the screen and
/// to find room above the cursor. The grid truncates history to its limit
/// at the end; these tests stay under it.
struct Hot {
    /// Oldest first; the last `lines` are the screen.
    rows: Vec<Row<Cell>>,
    lines: usize,
    columns: usize,
    cursor: Point,
    input_needs_wrap: bool,
    display_offset: usize,
    rows_above: usize,
    /// The loop's rows fell short of the screen before counting those above.
    short: bool,
}

impl Dimensions for Hot {
    fn total_lines(&self) -> usize {
        self.rows.len() + self.rows_above
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

fn leading_spacer() -> Cell {
    let mut cell = Cell::default();
    cell.flags.insert(Flags::LEADING_WIDE_CHAR_SPACER);
    cell
}

impl Hot {
    fn rows_below_anchor(&self, columns: usize) -> usize {
        if self.display_offset == 0 {
            return 0;
        }
        self.display_offset + self.lines - usize::from(columns > self.columns)
    }

    fn reflow(&mut self, columns: usize, carry: Vec<Cell>) {
        match columns.cmp(&self.columns) {
            std::cmp::Ordering::Greater => self.grow_columns(columns, carry),
            std::cmp::Ordering::Less => self.shrink_columns(columns, carry),
            std::cmp::Ordering::Equal => {}
        }
    }

    fn grow_columns(&mut self, columns: usize, carry: Vec<Cell>) {
        let below_anchor = self.rows_below_anchor(columns);
        let should_reflow = |row: &Row<Cell>| -> bool {
            let len = Column(row.len());
            len.0 > 0 && len < columns && row[len - 1].flags.contains(Flags::WRAPLINE)
        };
        self.columns = columns;
        let mut reversed: Vec<Row<Cell>> = Vec::with_capacity(self.rows.len() + 1);
        let mut cursor_line_delta = 0;
        if self.input_needs_wrap {
            self.input_needs_wrap = false;
            self.cursor.column += 1;
        }
        // The cold rows left this row being filled.
        if !carry.is_empty() {
            let len = carry.len();
            reversed.push(Row::from_vec(carry, len));
        }
        let rows = std::mem::take(&mut self.rows);
        let n = rows.len();
        for (j, mut row) in rows.into_iter().enumerate() {
            let i = n - 1 - j;
            let last_row = match reversed.last_mut() {
                Some(last_row) if should_reflow(last_row) => last_row,
                _ => {
                    reversed.push(row);
                    continue;
                }
            };
            if let Some(cell) = last_row.last_mut() {
                cell.flags.remove(Flags::WRAPLINE);
            }
            let mut last_len = last_row.len();
            if last_len >= 1
                && last_row[Column(last_len - 1)]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                last_row.shrink(last_len - 1);
                last_len -= 1;
            }
            let mut num_wrapped = columns - last_len;
            let len = min(row.len(), num_wrapped);
            let mut cells = if row[Column(len - 1)].flags.contains(Flags::WIDE_CHAR) {
                num_wrapped -= 1;
                let mut cells = row.front_split_off(len - 1);
                cells.push(leading_spacer());
                cells
            } else {
                row.front_split_off(len)
            };
            last_row.append(&mut cells);
            let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
            if i == cursor_buffer_line {
                let mut target = self.cursor.sub(&*self, Boundary::Cursor, num_wrapped);
                if target.column.0 == 0 && row.is_clear() {
                    self.input_needs_wrap = true;
                    target = target.sub(&*self, Boundary::Cursor, 1);
                }
                self.cursor.column = target.column;
                let line_delta = self.cursor.line - target.line;
                if line_delta != 0 && row.is_clear() {
                    self.display_offset = self.display_offset.saturating_sub(1);
                    continue;
                }
                cursor_line_delta += line_delta.0 as usize;
            } else if row.is_clear() {
                if i < below_anchor {
                    self.display_offset = self.display_offset.saturating_sub(1);
                }
                if i < cursor_buffer_line {
                    self.cursor.line += 1;
                }
                continue;
            }
            if let Some(cell) = last_row.last_mut() {
                cell.flags.insert(Flags::WRAPLINE);
            }
            reversed.push(row);
        }
        // The cold rows above count toward filling the screen.
        self.short |= reversed.len() < self.lines;
        let filled = reversed.len() + self.rows_above;
        if filled < self.lines {
            let delta = (self.lines - filled) as i32;
            self.cursor.line = max(self.cursor.line - delta, Line(0));
            reversed.resize_with(reversed.len() + delta as usize, || Row::new(columns));
        }
        if cursor_line_delta != 0 {
            let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
            // And toward the room above the cursor.
            let available = min(
                cursor_buffer_line,
                reversed.len() + self.rows_above - self.lines,
            );
            let overflow = cursor_line_delta.saturating_sub(available);
            reversed.truncate(reversed.len() + overflow - cursor_line_delta);
            self.display_offset = self
                .display_offset
                .saturating_sub(cursor_line_delta - overflow);
            self.cursor.line = max(self.cursor.line - overflow, Line(0));
        }
        for row in &mut reversed {
            if row.len() < columns {
                row.grow(columns);
            }
        }
        self.rows = reversed;
        self.display_offset = min(self.display_offset, self.history_size());
    }

    fn shrink_columns(&mut self, columns: usize, carry: Vec<Cell>) {
        let below_anchor = self.rows_below_anchor(columns);
        self.columns = columns;
        if self.input_needs_wrap {
            self.input_needs_wrap = false;
            self.cursor.column += 1;
        }
        let mut new_raw = Vec::with_capacity(self.rows.len());
        // The cold rows left these cells buffered.
        let mut buffered: Option<Vec<Cell>> = (!carry.is_empty()).then_some(carry);
        let rows = std::mem::take(&mut self.rows);
        let n = rows.len();
        let cursor_line_before = self.cursor.line;
        let mut cursor_pushed_up = 0;
        let mut added_on_screen = 0;
        for (j, mut row) in rows.into_iter().enumerate() {
            let i = n - 1 - j;
            if let Some(buffered) = buffered.take() {
                let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
                if i == cursor_buffer_line {
                    self.cursor.column += buffered.len();
                }
                row.append_front(buffered);
            }
            loop {
                if columns == 1 && row[Column(0)].flags.contains(Flags::WIDE_CHAR) {
                    row[Column(0)].clear_wide_char();
                    if row.len() > 1 && row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER) {
                        let mut head = row.front_split_off(1);
                        let spacer = row.front_split_off(1);
                        if spacer[0].flags.contains(Flags::WRAPLINE) {
                            head[0].flags.insert(Flags::WRAPLINE);
                        }
                        row.append_front(head);
                        let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
                        if i == cursor_buffer_line && self.cursor.column > 0 {
                            self.cursor.column -= 1;
                        }
                    }
                }
                let mut wrapped = match row.shrink(columns) {
                    Some(wrapped) => wrapped,
                    None => {
                        let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
                        if i == cursor_buffer_line && self.cursor.column > columns {
                            Vec::new()
                        } else {
                            new_raw.push(row);
                            break;
                        }
                    }
                };
                if row.len() >= columns && row[Column(columns - 1)].flags.contains(Flags::WIDE_CHAR)
                {
                    let wide_char =
                        std::mem::replace(&mut row[Column(columns - 1)], leading_spacer());
                    wrapped.insert(0, wide_char);
                    let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
                    if i == cursor_buffer_line && self.cursor.column >= columns - 1 {
                        self.cursor.column += 1;
                    }
                }
                let len = wrapped.len();
                if len > 0
                    && wrapped[len - 1]
                        .flags
                        .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    if len == 1 {
                        row[Column(columns - 1)].flags.insert(Flags::WRAPLINE);
                        new_raw.push(row);
                        break;
                    } else {
                        wrapped[len - 2].flags.insert(Flags::WRAPLINE);
                        wrapped.truncate(len - 1);
                    }
                }
                new_raw.push(row);
                if let Some(cell) = new_raw.last_mut().and_then(|r| r.last_mut()) {
                    cell.flags.insert(Flags::WRAPLINE);
                }
                if wrapped
                    .last()
                    .map(|c| c.flags.contains(Flags::WRAPLINE) && i >= 1)
                    .unwrap_or(false)
                    && wrapped.len() < columns
                {
                    if let Some(cell) = wrapped.last_mut() {
                        cell.flags.remove(Flags::WRAPLINE);
                    }
                    buffered = Some(wrapped);
                    break;
                } else {
                    let cursor_buffer_line = self.lines - self.cursor.line.0 as usize - 1;
                    if (i == cursor_buffer_line && self.cursor.column < columns)
                        || i < cursor_buffer_line
                    {
                        self.cursor.line = max(self.cursor.line - 1, Line(0));
                        cursor_pushed_up += 1;
                    }
                    if i == cursor_buffer_line && self.cursor.column >= columns {
                        self.cursor.column -= columns;
                    }
                    if i < self.lines {
                        added_on_screen += 1;
                    }
                    let occ = wrapped.len();
                    if occ < columns {
                        wrapped.resize_with(columns, Cell::default);
                    }
                    row = Row::from_vec(wrapped, occ);
                    if i < below_anchor {
                        self.display_offset += 1;
                    }
                }
            }
        }
        let mut reversed: Vec<Row<Cell>> = new_raw.into_iter().rev().collect();
        let cursor_line = cursor_line_before.0 as isize - cursor_pushed_up;
        let below = (self.lines as isize - 1 - cursor_line).max(0) as usize;
        let blank = reversed
            .iter()
            .take(below)
            .take_while(|row| row.is_clear())
            .count();
        let room = min(added_on_screen, blank);
        if room > 0 {
            reversed.drain(..room);
            self.cursor.line = Line((cursor_line + room as isize).max(0) as i32);
            self.display_offset = self.display_offset.saturating_sub(room);
        }
        reversed.reverse();
        self.rows = reversed;
        self.display_offset = min(self.display_offset, self.history_size());
        let on_screen = self.rows.len() - self.lines + self.cursor.line.0 as usize;
        if self.cursor.column == columns
            && !self.rows[on_screen][Column(columns - 1)]
                .flags
                .contains(Flags::WRAPLINE)
        {
            self.input_needs_wrap = true;
            self.cursor.column -= 1;
        } else {
            self.cursor = self.cursor.grid_clamp(&*self, Boundary::Cursor);
        }
    }
}

/// A grid's content before a resize: rows, oldest first, the last `lines`
/// of which are the screen, and the cursor and view.
#[derive(Clone)]
struct Scene {
    rows: Vec<Row<Cell>>,
    lines: usize,
    w: usize,
    cursor: Point,
    input_needs_wrap: bool,
    offset: usize,
}

impl Scene {
    /// `rows` with a blank screen of `lines` below them and the cursor at
    /// its top.
    fn of(mut rows: Vec<Row<Cell>>, lines: usize) -> Self {
        let w = rows[0].len();
        rows.extend((0..lines).map(|_| Row::new(w)));
        Self {
            rows,
            lines,
            w,
            cursor: Point::new(Line(0), Column(0)),
            input_needs_wrap: false,
            offset: 0,
        }
    }

    fn grid(&self) -> Grid<Cell> {
        let lines = self.lines;
        // The grid as it was before the cold store: the reference.
        let new = || Grid::<Cell>::new(lines, self.w, self.rows.len() * 64 + 1024);
        let mut grid = crate::grid::with_cold_config(None, new);
        let (history, screen) = self.rows.split_at(self.rows.len() - lines);
        for row in history {
            grid[Line(0)] = row.clone();
            grid.scroll_up(&(Line(0)..Line(lines as i32)), 1);
        }
        for (i, row) in screen.iter().enumerate() {
            grid[Line(i as i32)] = row.clone();
        }
        assert_eq!(grid.history_size(), history.len());
        grid.cursor.point = self.cursor;
        grid.cursor.input_needs_wrap = self.input_needs_wrap;
        grid.display_offset = self.offset;
        grid
    }
}

/// What a resize left: every row (oldest first), the cursor and the view.
#[derive(Debug, PartialEq)]
struct After {
    rows: Vec<Row<Cell>>,
    cursor: Point,
    input_needs_wrap: bool,
    offset: usize,
}

fn grid_after(scene: &Scene, c: usize) -> After {
    let mut grid = scene.grid();
    grid.resize(true, scene.lines, c);
    let rows = (grid.topmost_line().0..=grid.bottommost_line().0)
        .map(|l| grid[Line(l)].clone())
        .collect();
    After {
        rows,
        cursor: grid.cursor.point,
        input_needs_wrap: grid.cursor.input_needs_wrap,
        offset: grid.display_offset,
    }
}

/// The scene's oldest rows that are cold.
#[derive(Clone, Copy, Debug)]
enum Cold {
    /// Regular lines in the first `closed` rows, then an open line whose
    /// first `open` rows are cold. With `promoted`, the open line's records
    /// hold all of its `whole` rows, as after a promotion moved the rest
    /// into the hot ring: its shape knows cells past the cold rows.
    Lines {
        closed: usize,
        open: usize,
        whole: usize,
        promoted: bool,
    },
    /// A run of any rows whose last line goes on in the hot rows: the
    /// reference loop rewraps it ([`reflow_ref_open`]), and it stays rows.
    Run(usize),
}

impl Cold {
    fn rows(&self) -> usize {
        match *self {
            Cold::Lines { closed, open, .. } => closed + open,
            Cold::Run(n) => n,
        }
    }
}

/// What [`check_resizes`] saw.
#[derive(Clone, Copy, Debug, Default)]
struct SplitSeen {
    resizes: u64,
    carries: u64,
    spacers: u64,
    /// The cold rows' offset change was not zero.
    offset_moved: u64,
    /// The hot rows fell short of the screen, so `rows_above` mattered.
    short: u64,
    /// The open line's shape held cells past its cold rows.
    past_cold: u64,
    /// Cold rows promoted under the screen between resizes.
    promoted: u64,
}

impl SplitSeen {
    fn add(&mut self, o: SplitSeen) {
        self.resizes += o.resizes;
        self.carries += o.carries;
        self.spacers += o.spacers;
        self.offset_moved += o.offset_moved;
        self.short += o.short;
        self.past_cold += o.past_cold;
        self.promoted += o.promoted;
    }
}

/// A cold line as the store keeps it: its shape, written cells and state.
struct Kept {
    shape: Shape,
    written: Vec<Cell>,
    st: State,
    open: bool,
}

/// Resize `scene` through `widths` twice: with `Grid::resize`, and split
/// as the store will split it, the cold pass over `cold` (`step`,
/// `step_open` and `offset_delta` per line, or `reflow_ref_open`) followed
/// by the hot pass ([`Hot`]) from its carry. After every resize the rows,
/// the cursor and the view must agree.
fn check_resizes(scene: &Scene, cold: Cold, widths: &[usize]) -> SplitSeen {
    let mut seen = SplitSeen::default();
    let ncold = cold.rows();
    let margin = scene.rows.len() % 3;
    let mut w = scene.w;
    let mut lines: Vec<Kept> = Vec::new();
    let mut raw: Option<Vec<Row<Cell>>> = None;
    match cold {
        Cold::Lines {
            closed,
            open,
            whole,
            promoted,
        } => {
            let (enc, decoded) = check_codec(&scene.rows[..closed], w, &Caps::PRODUCT);
            for (l, d) in enc.lines.iter().zip(decoded) {
                assert!(l.complete && !l.irregular);
                let shape = d.shape(w as u32);
                let st = rewrap::written_state(&shape);
                lines.push(Kept {
                    shape,
                    written: d.written,
                    st,
                    open: false,
                });
            }
            let take = if promoted { whole } else { open };
            let (enc, mut decoded) =
                check_codec(&scene.rows[closed..closed + take], w, &Caps::PRODUCT);
            assert_eq!(enc.lines.len(), 1);
            let d = decoded.remove(0);
            let shape = d.shape(w as u32);
            let mut st = rewrap::written_state(&shape);
            st.k = open as u64;
            if promoted {
                let e = shape.boundary(0, st.k, w as u32);
                st.l = if e >= shape.d { ALL } else { e };
            }
            lines.push(Kept {
                shape,
                written: d.written,
                st,
                open: true,
            });
        }
        Cold::Run(n) => raw = Some(scene.rows[..n].to_vec()),
    }
    let mut grid = scene.grid();
    let mut hot = Hot {
        rows: scene.rows[ncold..].to_vec(),
        lines: scene.lines,
        columns: w,
        cursor: scene.cursor,
        input_needs_wrap: scene.input_needs_wrap,
        display_offset: scene.offset,
        rows_above: ncold,
        short: false,
    };
    for &c in widths {
        if c == w || c < 2 {
            continue;
        }
        seen.resizes += 1;
        grid.resize(true, scene.lines, c);
        let want = After {
            rows: (grid.topmost_line().0..=grid.bottommost_line().0)
                .map(|l| grid[Line(l)].clone())
                .collect(),
            cursor: grid.cursor.point,
            input_needs_wrap: grid.cursor.input_needs_wrap,
            offset: grid.display_offset,
        };
        let total = hot.rows_above + hot.rows.len();
        let first_below = total.saturating_sub(hot.rows_below_anchor(c)) as u64;
        let mut got = Vec::new();
        let mut delta = 0i64;
        let mut carry = Vec::new();
        if let Some(rows) = raw.take() {
            let n = rows.len() as u64;
            let (rows, attribution, run_carry) = reflow_ref_open(rows, w, c);
            delta = fuzzing::attribution_below(&attribution, n.saturating_sub(first_below));
            got.extend(rows.iter().cloned());
            raw = Some(rows);
            carry = run_carry;
        } else {
            let mut t = 0u64;
            for kept in &mut lines {
                let (shape, st) = (&kept.shape, &kept.st);
                let below = (t + st.k).saturating_sub(max(t, first_below));
                t += st.k;
                delta += rewrap::offset_delta(shape, st, w as u32, c as u32, kept.open, below);
                let next = if kept.open {
                    seen.past_cold += u64::from(shape.boundary(st.h, st.k, w as u32) < shape.d);
                    let (next, open) = rewrap::step_open(shape, st, w as u32, c as u32);
                    seen.spacers += u64::from(open == rewrap::Carry::Spacer);
                    carry =
                        rewrap::carry_cells(shape, &kept.written, 0, &open, c > w, Flags::empty());
                    next
                } else {
                    rewrap::step(shape, st, w as u32, c as u32)
                };
                got.extend(rows_of(shape, &kept.written, &next, c as u32, kept.open));
                kept.st = next;
            }
            // A widening can carry all of the open line's cold rows.
            lines.retain(|kept| kept.st.k > 0);
        }
        seen.carries += u64::from(!carry.is_empty());
        seen.offset_moved += u64::from(delta != 0);
        // The hot pass.
        hot.rows_above = got.len();
        hot.display_offset = usize::try_from(hot.display_offset as i64 + delta).unwrap();
        hot.short = false;
        hot.reflow(c, carry);
        seen.short += u64::from(hot.short);
        got.extend(hot.rows.iter().cloned());
        let split = After {
            rows: got,
            cursor: hot.cursor,
            input_needs_wrap: hot.input_needs_wrap,
            offset: hot.display_offset,
        };
        if split != want {
            assert_eq!(
                split.rows.len(),
                want.rows.len(),
                "rows after {w} -> {c}, {cold:?}"
            );
            for (r, (a, b)) in split.rows.iter().zip(&want.rows).enumerate() {
                assert!(
                    a == b,
                    "row {r} after {w} -> {c}, {cold:?}: split {a:?} grid {b:?}"
                );
            }
            assert_eq!(
                (split.cursor, split.input_needs_wrap, split.offset),
                (want.cursor, want.input_needs_wrap, want.offset),
                "cursor and view after {w} -> {c}, {cold:?}"
            );
        }
        w = c;
        // Promote for the screen (design 5.5, step 4.5): a widening can
        // merge hot rows until cold ones are under the screen.
        let need = (scene.lines + margin).saturating_sub(hot.rows.len());
        let promoted = promote(&mut lines, &mut raw, w, need);
        seen.promoted += promoted.len() as u64;
        hot.rows_above -= promoted.len();
        hot.rows.splice(0..0, promoted);
    }
    seen
}

/// Move the newest `rows` cold rows (at width `w`) out of the cold part,
/// oldest first, as the store's promotion does: whole lines while they
/// fit, then the last rows of the next one, which is cut and becomes open.
fn promote(
    lines: &mut Vec<Kept>,
    raw: &mut Option<Vec<Row<Cell>>>,
    w: usize,
    mut rows: usize,
) -> Vec<Row<Cell>> {
    if let Some(run) = raw.as_mut() {
        let at = run.len().saturating_sub(rows);
        return run.split_off(at);
    }
    let mut out = Vec::new();
    while rows > 0 {
        let Some(kept) = lines.last_mut() else {
            break;
        };
        let st = &kept.st;
        let r = (rows as u64).min(st.k);
        let mut moved = Vec::new();
        rewrap::materialize(
            &kept.shape,
            &kept.written,
            st,
            w as u32,
            kept.open,
            Flags::empty(),
            st.k - r,
            r as u32,
            &mut |row| moved.push(row),
        );
        moved.append(&mut out);
        out = moved;
        rows -= r as usize;
        if r == st.k {
            lines.pop();
        } else {
            // The line keeps its first rows, every one of which now wraps
            // into a hot row; the cells past them belong to those rows.
            let e = kept.shape.boundary(st.h, st.k - r, w as u32);
            kept.st.k -= r;
            kept.st.l = if e >= kept.shape.d {
                ALL
            } else {
                e.min(kept.st.l)
            };
            kept.open = true;
        }
    }
    out
}

/// A scene whose cold part ends inside an open line: regular lines (the
/// open one cut by [`open_line`]) or, with `run`, a run of any rows that
/// ends in it. Below the cold part are the open line's other rows, maybe
/// more lines and blank rows, then the screen.
fn open_scene(e: &mut Rng, links: &[Hyperlink], run: bool) -> Option<(Scene, Cold)> {
    let w = width(e);
    let lines = 1 + e.below(6) as usize;
    let (open, k) = open_line(e, w, links)?;
    let mut rows = Vec::new();
    for _ in 0..e.below(3) {
        let line = if run && e.chance(1, 2) {
            fuzzing::rows(e, w, 1, Mix::Any, links)
        } else {
            printed_line(e, w, links)
        };
        if run || is_regular(&line, w, true) {
            rows.extend(line);
        }
    }
    let closed = rows.len();
    let promoted = !run && e.chance(1, 2) && is_regular(&open, w, true);
    let mut hot = open[k..].to_vec();
    // Sometimes the first hot cell is no longer wide (an edit after the
    // wrap): the grid's loop never reads it for the cold rows.
    if !promoted && e.chance(1, 4) && hot[0][Column(0)].flags.contains(Flags::WIDE_CHAR) {
        hot[0][Column(0)] = Cell {
            c: 'x',
            ..Cell::default()
        };
        hot[0][Column(1)] = Cell::default();
    }
    rows.extend_from_slice(&open[..k]);
    let ncold = rows.len();
    rows.extend(hot);
    for _ in 0..e.below(3) {
        rows.extend(printed_line(e, w, links));
    }
    let blank = e.below(4) as usize + lines.saturating_sub(rows.len() - ncold);
    rows.extend((0..blank).map(|_| Row::new(w)));
    // The bottom row never wraps: nothing is below it.
    let last = rows.len() - 1;
    rows[last][Column(w - 1)].flags.remove(Flags::WRAPLINE);
    let history = rows.len() - lines;
    let offset = match e.below(3) {
        0 => 0,
        // The view's bottom edge in the cold rows.
        1 => (rows.len() - ncold + e.below(ncold as u64 + 1) as usize).min(history),
        _ => e.below(history as u64 + 1) as usize,
    };
    let line = Line(e.below(lines as u64) as i32);
    let (cursor, input_needs_wrap) = if e.chance(1, 4) {
        (Point::new(line, Column(w - 1)), true)
    } else {
        (Point::new(line, Column(e.below(w as u64) as usize)), false)
    };
    let scene = Scene {
        rows,
        lines,
        w,
        cursor,
        input_needs_wrap,
        offset,
    };
    let cold = if run {
        Cold::Run(ncold)
    } else {
        Cold::Lines {
            closed,
            open: k,
            whole: open.len(),
            promoted,
        }
    };
    Some((scene, cold))
}

/// The port of the grid's column reflow, with nothing cold, is the grid's.
#[test]
fn the_hot_pass_port_is_the_grids_column_reflow() {
    let links = link_pool();
    let mut resizes = 0;
    for seed in 0..seeds(400) {
        let mut e = Rng::new(seed);
        let Some((scene, _)) = open_scene(&mut e, &links, seed % 2 == 0) else {
            continue;
        };
        let c = width(&mut e);
        if c == scene.w {
            continue;
        }
        let want = grid_after(&scene, c);
        let mut hot = Hot {
            rows: scene.rows.clone(),
            lines: scene.lines,
            columns: scene.w,
            cursor: scene.cursor,
            input_needs_wrap: scene.input_needs_wrap,
            display_offset: scene.offset,
            rows_above: 0,
            short: false,
        };
        hot.reflow(c, Vec::new());
        let got = After {
            rows: hot.rows,
            cursor: hot.cursor,
            input_needs_wrap: hot.input_needs_wrap,
            offset: hot.display_offset,
        };
        assert!(got == want, "seed {seed}, {} -> {c}", scene.w);
        resizes += 1;
    }
    assert!(resizes > 300, "{resizes} resizes");
}

/// `step_open` and its carry, `reflow_ref_open`, and `offset_delta` for
/// every cold line, against `Grid::resize` of a grid that holds the open
/// line's cold rows and its hot rows, over sequences of one to four
/// resizes: the cold pass, then the hot pass from the carry, give the
/// grid's rows, cursor and view each time.
#[test]
fn open_lines_resize_as_the_grid() {
    let links = link_pool();
    let mut seen = SplitSeen::default();
    let (mut runs, mut promoted) = (0, 0);
    for seed in 0..seeds(1200) {
        let mut e = Rng::new(seed);
        let run = e.chance(1, 4);
        let Some((scene, cold)) = open_scene(&mut e, &links, run) else {
            continue;
        };
        let widths: Vec<usize> = (0..1 + e.below(4)).map(|_| width(&mut e)).collect();
        let s = check_resizes(&scene, cold, &widths);
        seen.add(s);
        match cold {
            Cold::Run(_) => runs += s.resizes,
            Cold::Lines { promoted: true, .. } => promoted += s.resizes,
            _ => {}
        }
    }
    eprintln!("{seen:?}, {runs} through the reference loop, {promoted} promoted");
    assert!(
        seen.resizes > 1500
            && seen.carries > 800
            && seen.offset_moved > 120
            && seen.short > 70
            && seen.past_cold > 450
            && seen.promoted > 140
            && runs > 300
            && promoted > 500,
        "{seen:?}, {runs} through the reference loop, {promoted} promoted"
    );
}

// ------------------------------------------- the spacers a widening keeps

/// `Shape::kept_leads` walks runs; it finds what the spacer-by-spacer walk
/// finds, on shapes of any units (spacers side by side, spacers before
/// narrow cells), from any start, at any width and row limit.
#[test]
fn kept_leads_match_the_spacer_walk_on_any_shape() {
    let (mut sets, mut kept) = (0u64, 0u64);
    for seed in 0..seeds(3000) {
        let mut e = Rng::new(seed);
        let mut shape = Shape::new(2 + e.below(40) as u32);
        for _ in 0..e.below(40) {
            let kind = *e.pick(&[K_NARROW, K_WIDE, K_WIDE, K_LEAD, K_LEAD, K_WIDE_LONE]);
            shape.push_units(kind, 1 + e.below(if kind == K_WIDE { 40 } else { 6 }));
        }
        shape.n = shape.d;
        let h = if e.chance(1, 2) {
            0
        } else {
            e.below(shape.d + 1)
        };
        let st = State {
            h,
            ..rewrap::written_state(&shape)
        };
        for _ in 0..4 {
            let c = 2 + e.below(30) as u32;
            let rows = e.below(shape.rows_to(h, shape.d + 4, c) + 3);
            let mut got = Vec::new();
            shape.kept_leads(h, c, rows, |x| got.push(x));
            got.dedup();
            let want = fuzzing::survivors_by_spacer(&shape, &st, c, rows);
            assert_eq!(
                got.iter().copied().collect::<rewrap::SmallSet>(),
                want,
                "{c} columns, {rows} rows from {h}: {shape:?}"
            );
            assert!(got.windows(2).all(|p| p[0] < p[1]), "in order");
            assert_eq!(rewrap::survivors(&shape, &st, c, rows), want);
            sets += 1;
            kept += want.len() as u64;
        }
    }
    eprintln!("{sets} sets, {kept} spacers kept");
    assert!(
        sets > 6_000 && kept > 700,
        "{sets} sets, {kept} spacers kept"
    );
}

/// `rows` rows of wide characters printed at 3 columns: each row is a wide
/// character, its spacer and a leading spacer, so every row but the last
/// of a complete line ends with one. Built from runs.
fn wide_prefix(rows: u64, open: bool) -> Shape {
    let leads = if open { rows } else { rows - 1 };
    Shape::from_runs(
        3,
        rows,
        2 * rows,
        2 * rows,
        2 * rows + leads,
        vec![WideRun {
            start: 0,
            // An open part's last spacer lists the first hot cell.
            count: rows + u64::from(open),
            stride: 2,
        }],
        vec![LeadRun {
            written: 2,
            x: 2,
            step: 3,
            count: leads,
            before: 0,
        }],
        open,
    )
}

/// An open prefix of ten million rows of wide characters at 3 columns,
/// widened to an even width, keeps none of its spacers, and finding that
/// costs a few steps, not one per spacer. An odd width keeps every
/// `(c - 1) / 2`th spacer, at a cost of one step per spacer kept.
#[test]
fn a_widening_keeps_spacers_by_runs() {
    use super::shape::counter;
    // The runs are what printing gives.
    for open in [false, true] {
        let rows = print_text(3, &Pen::default(), &"\u{754c}".repeat(1000));
        let rows = if open { &rows[..999] } else { &rows[..] };
        let printed = decode_all(&encode(rows, 3, &Caps::PRODUCT))[0].shape(3);
        assert_eq!(printed, wide_prefix(rows.len() as u64, open));
    }
    const ROWS: u64 = 10_000_000;
    for open in [false, true] {
        let shape = wide_prefix(ROWS, open);
        let mut st = rewrap::written_state(&shape);
        st.k = ROWS;
        for c in [4u32, 6, 8, 200] {
            counter::take();
            let next = if open {
                rewrap::step_open(&shape, &st, 3, c).0
            } else {
                rewrap::step(&shape, &st, 3, c)
            };
            let steps = counter::take();
            assert!(next.alive.is_empty(), "nothing kept at {c}");
            eprintln!("open {open}, 3 -> {c}: {steps} steps");
            assert!(
                steps < 100,
                "{steps} steps for {ROWS} rows at {c}, open {open}"
            );
        }
    }
    // Every (c - 1) / 2th spacer kept at odd widths: work follows them.
    const KEPT_ROWS: u64 = 1_000_000;
    for open in [false, true] {
        let shape = wide_prefix(KEPT_ROWS, open);
        let mut st = rewrap::written_state(&shape);
        st.k = KEPT_ROWS;
        for c in [5u32, 7, 9] {
            counter::take();
            let next = if open {
                rewrap::step_open(&shape, &st, 3, c).0
            } else {
                rewrap::step(&shape, &st, 3, c)
            };
            let steps = counter::take();
            let c1 = u64::from(c) - 1;
            // Rows of `c - 1` cells end at multiples of `c - 1`; spacers
            // stand before every even position up to the last one.
            let last_lead = if open {
                2 * KEPT_ROWS
            } else {
                2 * KEPT_ROWS - 2
            };
            let limit = if open { next.k } else { next.k - 1 };
            let kept = (last_lead / c1).min(limit);
            let got: Vec<u64> = next.alive.iter().collect();
            assert_eq!(got.len() as u64, kept, "kept at {c}, open {open}");
            assert!(
                got.iter()
                    .enumerate()
                    .all(|(i, &x)| x == (i as u64 + 1) * c1)
            );
            eprintln!("open {open}, 3 -> {c}: {steps} steps, {kept} kept");
            assert!(steps < kept + 100, "{steps} steps for {kept} kept at {c}");
        }
    }
    // The spacer-by-spacer walk takes a step or more per spacer.
    let n = if cfg!(debug_assertions) {
        100_000
    } else {
        ROWS
    };
    let shape = wide_prefix(n, true);
    let mut st = rewrap::written_state(&shape);
    st.k = n;
    counter::take();
    let old = fuzzing::survivors_by_spacer(&shape, &st, 4, n + 1);
    let steps = counter::take();
    assert!(old.is_empty());
    eprintln!("spacer by spacer, {n} rows, 3 -> 4: {steps} steps");
    assert!(steps >= n);
}

// ------------------------------------------------------ the offset change

/// The display-offset attribution per old row, walking the rows one at a
/// time as the grid's loop does (the first, per-row rule, kept as an oracle
/// for [`rewrap::offset_delta`]). `open`: every row wraps, and the loop
/// stops at the end of the last one.
fn walk_attribution(shape: &Shape, st: &State, w: u32, c: u32, open: bool) -> Vec<i32> {
    let k = if open { st.k } else { st.k.max(1) };
    let mut out = vec![0; k as usize];
    if k == 0 || w == c {
        return out;
    }
    let (wl, cl) = (u64::from(w), u64::from(c));
    let mut old = shape.rows(st.h, w);
    if c < w {
        // Old row `j` owns the new rows from the first new start past
        // `b_j - c` up to the next old row's.
        let k2 = if open {
            rewrap::step_open(shape, st, w, c).0.k
        } else {
            rewrap::step(shape, st, w, c).k
        };
        let mut new = shape.rows(st.h, c);
        let mut owner = 0u64;
        for j in 1..k {
            old.skip_rows(1);
            let idx = match old.start.checked_sub(cl) {
                Some(x) if x >= st.h => {
                    new.seek(x + 1);
                    new.index
                }
                _ => 0,
            };
            out[j as usize - 1] = (min(idx, k2) - min(owner, k2)) as i32 - 1;
            owner = idx;
        }
        out[k as usize - 1] = (k2 - min(owner, k2)) as i32 - 1;
        return out;
    }
    // The pull loop on row lengths: the row being filled (its length,
    // whether it ends with a spacer, whether it wraps).
    let p = shape.boundary(st.h, k - 1, w);
    let e = max(p, shape.n);
    let mut cur: Option<(u64, bool, bool)> = None;
    for j in 0..k {
        let last = j + 1 == k && !open;
        let start = old.start;
        let content = if last {
            wl
        } else {
            old.skip_rows(1);
            old.start - start
        };
        let lead = !last && content + 1 == wl;
        let row_len = content + u64::from(lead);
        cur = match cur {
            Some((len, ends_lead, true)) if len < cl => {
                let len = len - u64::from(ends_lead);
                let room = cl - len;
                let mut pull = min(row_len, room);
                let mut new_lead = false;
                if pull <= content && shape.is_wide(start + pull - 1) {
                    pull -= 1;
                    new_lead = true;
                }
                let filled = len + pull + u64::from(new_lead);
                let rest = row_len - pull;
                if rest == 0 || (last && e <= start + pull) {
                    out[j as usize] = -1;
                    let pulled_lead = lead && pull == row_len;
                    Some((filled, pulled_lead || new_lead, !last))
                } else {
                    Some((rest, lead, !last))
                }
            }
            _ => Some((row_len, lead, !last)),
        };
    }
    out
}

/// `offset_delta` takes a few walks over runs; it sums what the per-row
/// walk gives, for every count of rows below the anchor, on lines from
/// printing (closed and open, written, stepped and trimmed).
#[test]
fn offset_delta_sums_the_per_row_walk() {
    let links = link_pool();
    let (mut checked, mut moved) = (0u64, 0u64);
    for seed in 0..seeds(600) {
        let mut e = Rng::new(seed);
        let w0 = width(&mut e);
        let open = e.chance(1, 2);
        let (rows, complete) = if open {
            let Some((rows, k)) = open_line(&mut e, w0, &links) else {
                continue;
            };
            (rows[..k].to_vec(), false)
        } else {
            let rows = printed_line(&mut e, w0, &links);
            if !is_regular(&rows, w0, true) {
                continue;
            }
            (rows, true)
        };
        let line = &decode_all(&encode(&rows, w0, &Caps::PRODUCT))[0];
        let shape = line.shape(w0 as u32);
        let mut st = rewrap::written_state(&shape);
        if !complete {
            st.k = shape.k0;
        }
        let mut w = w0 as u32;
        for _ in 0..4 {
            let c = width(&mut e) as u32;
            if c == w {
                continue;
            }
            if !open && e.chance(1, 4) {
                st = rewrap::trim_front(&shape, &st, w, e.below(st.k));
            }
            let walk = walk_attribution(&shape, &st, w, c, open);
            for below in 0..=st.k + 1 {
                let want = fuzzing::attribution_below(&walk, below);
                let got = rewrap::offset_delta(&shape, &st, w, c, open, below);
                assert_eq!(got, want, "{below} below, {w} -> {c}, open {open}: {st:?}");
                checked += 1;
                moved += u64::from(want != 0);
            }
            st = if open {
                rewrap::step_open(&shape, &st, w, c).0
            } else {
                rewrap::step(&shape, &st, w, c)
            };
            w = c;
            if st.k == 0 {
                break;
            }
        }
    }
    eprintln!("{checked} sums, {moved} not zero");
    assert!(
        checked > 9_000 && moved > 7_000,
        "{checked} sums, {moved} not zero"
    );
}

// -------------------------------------------- lines of ten million rows

/// Counts this thread's allocations while a closure runs, so a test can
/// check that a walk over a line allocates nothing per row.
use super::alloc_count as counting;

/// `f`'s result, which must not allocate.
fn no_alloc<R>(what: &str, f: impl FnOnce() -> R) -> R {
    let (r, n) = counting::allocations(f);
    assert_eq!(n, 0, "{what} allocated {n} times");
    r
}

/// One line of 5 x 10^9 cells written at 500 columns: 10,000,000 rows, as
/// many as `scrollback = infinite` keeps, with 1,000 wide characters past
/// `u32::MAX`. Built from runs; every count is checked against arithmetic.
#[test]
fn a_line_of_ten_million_rows_steps_by_runs() {
    const CELLS: u64 = 5_000_000_000;
    const PRE: u64 = 4_400_000_000;
    const PAIRS: u64 = 1_000;
    const POST: u64 = CELLS - PRE - 2 * PAIRS;
    const ROWS: u64 = 10_000_000;
    let (shape, open_shape) = (
        huge(PRE, PAIRS, POST, 500, true),
        huge(PRE, PAIRS, POST, 500, false),
    );
    assert!(PRE > u64::from(u32::MAX));
    assert_eq!((shape.d, shape.n, shape.k0), (CELLS, CELLS, ROWS));
    assert_eq!((open_shape.d, open_shape.k0), (CELLS, ROWS));
    let st = rewrap::written_state(&shape);
    let a = |w: u64| Arith {
        pre: PRE,
        pairs: PAIRS,
        w,
    };

    // `next` past `u32::MAX`, at the run's edges.
    let mut short = 0;
    for (pos, w) in [
        (PRE - 7, 7),
        (PRE - 6, 7),
        (PRE - 5, 7),
        (PRE + 1, 2),
        (PRE + 1, 3),
        (PRE + 2 * PAIRS - 2, 3),
        (CELLS - 500, 500),
    ] {
        let end = pos + w;
        let want = if a(w).is_wide(end - 1) { end - 1 } else { end };
        short += u64::from(want < end);
        assert_eq!(
            rewrap::next(&shape, pos, w as u32),
            want,
            "next({pos}, {w})"
        );
    }
    assert!(short >= 2);

    // 500 -> 2: each row of 500 narrow cells becomes 250 rows, a wide one 1.
    let at2 = no_alloc("step 500 -> 2", || rewrap::step(&shape, &st, 500, 2));
    let k2 = PRE / 2 + PAIRS + POST / 2;
    assert_eq!(k2, 2_500_000_000);
    assert_eq!(at2.k, k2);
    assert!(at2.k > i32::MAX as u64, "row counts pass i32::MAX");
    assert_eq!(no_alloc("rows_nat", || rewrap::rows_nat(&shape, 0, 2)), k2);
    assert!(rewrap::is_natural(&shape, &at2, 2));
    // The anchor `b` rows up, in the narrow rows after the run:
    // each old row below it adds 249 rows.
    for b in [1, 2, 1_000, 1_000_000, POST / 500] {
        let got = no_alloc("offset_delta", || {
            rewrap::offset_delta(&shape, &st, 500, 2, false, b)
        });
        assert_eq!(got, 249 * b as i64, "{b} rows below");
    }
    assert_eq!(
        rewrap::offset_delta(&shape, &st, 500, 2, false, ROWS),
        k2 as i64 - ROWS as i64
    );

    // 2 -> 7, with rows of 7 everywhere but over the run.
    let at7 = no_alloc("step 2 -> 7", || rewrap::step(&shape, &at2, 2, 7));
    assert_eq!(at7.k, a(7).rows_to(CELLS));
    assert_eq!(at7, rewrap::natural(&shape, 0, 7, false));
    // Old rows of 2 cells below the anchor: the new rows covering them, and
    // one dropped for each that a pull emptied.
    for b in [1u64, 3, 7, 1_000_001] {
        let j = k2 - b;
        let start = shape.boundary(0, j, 2);
        assert_eq!(start, CELLS - 2 * b);
        let pushed = a(7).rows_to(start);
        let want = at7.k as i64 - pushed as i64 - b as i64;
        let got = no_alloc("offset_delta", || {
            rewrap::offset_delta(&shape, &at2, 2, 7, false, b)
        });
        assert_eq!(got, want, "{b} rows below at 2 -> 7");
    }

    // The line cap keeps the last 10,000,000 rows at 2 columns.
    let capped = no_alloc("trim_front", || {
        rewrap::trim_front(&shape, &at2, 2, k2 - ROWS)
    });
    assert_eq!((capped.h, capped.k), (CELLS - 2 * ROWS, ROWS));
    let capped7 = no_alloc("step 2 -> 7", || rewrap::step(&shape, &capped, 2, 7));
    assert_eq!(capped7.k, (2 * ROWS).div_ceil(7));
    let b = ROWS / 2;
    assert_eq!(
        rewrap::offset_delta(&shape, &capped, 2, 7, false, b),
        capped7.k as i64 - (2 * (ROWS - b)).div_ceil(7) as i64 - b as i64
    );

    // The same line open: every row wraps into the hot ring.
    let mut open = rewrap::written_state(&open_shape);
    open.k = open_shape.k0;
    // 500 -> 1024 keeps the rows that end by the cold end and carries the
    // rest, 5 x 10^9 mod 1024 cells.
    let (wide, carry) = no_alloc("step_open 500 -> 1024", || {
        rewrap::step_open(&open_shape, &open, 500, 1024)
    });
    let kept = CELLS / 1024;
    assert_eq!((wide.k, wide.l), (kept, kept * 1024));
    assert_eq!(carry, rewrap::Carry::Cells(kept * 1024..CELLS));
    assert_eq!(carry.len(), CELLS % 1024);
    for b in [1u64, 2, 1_000, ROWS] {
        let pushed = (500 * (ROWS - b)).div_ceil(1024);
        let want = (kept + 1) as i64 - pushed as i64 - b as i64;
        let got = no_alloc("offset_delta", || {
            rewrap::offset_delta(&open_shape, &open, 500, 1024, true, b)
        });
        assert_eq!(got, want, "{b} rows below, open, 500 -> 1024");
    }
    // 500 -> 7 buffers what is left past the last new row start before the
    // end, less than 7 cells.
    let (narrow, carry) = no_alloc("step_open 500 -> 7", || {
        rewrap::step_open(&open_shape, &open, 500, 7)
    });
    let (rows7, first_at_end) = *a(7).starts_until(CELLS).last().unwrap();
    assert_eq!(rows7, a(7).rows_to(CELLS));
    let last_start = first_at_end - 7;
    let (keep, from) = if last_start + 7 == CELLS {
        (rows7, CELLS)
    } else {
        (rows7 - 1, last_start)
    };
    assert_eq!(narrow.k, keep);
    assert_eq!(
        carry,
        if from == CELLS {
            rewrap::Carry::None
        } else {
            rewrap::Carry::Cells(from..CELLS)
        }
    );
    assert!(carry.len() < 7);
}

/// A line far past `u32::MAX` cells, built from runs: `pre` narrow cells,
/// `pairs` wide characters with their spacers, `post` narrow cells, in
/// records of whole rows at `w0`. `complete`: the last record ends the
/// line; otherwise the line is open and all its rows wrap.
fn huge(pre: u64, pairs: u64, post: u64, w0: u32, complete: bool) -> Shape {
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
    push(K_NARROW, pre, true);
    push(K_WIDE, pairs, true);
    push(K_NARROW, post, !complete);
    shape
}

// -------------------------------------------------------- corpus shapes

/// Lines shaped like each corpus of design section 7.2 (written at 120
/// columns, as there): what matters to a row count is where the wide
/// characters are and where the content ends. `readline_dch`'s lines are
/// irregular, so they never reach the recount, and it is left out.
fn corpus_line(kind: &str, e: &mut Rng, links: &[Hyperlink]) -> Vec<Row<Cell>> {
    const W: usize = 120;
    let ascii = |e: &mut Rng, n: usize| -> String {
        (0..n)
            .map(|_| char::from(b' ' + e.below(95) as u8))
            .collect()
    };
    let words = |e: &mut Rng, n: usize| -> String {
        let mut s = String::new();
        while s.len() < n {
            s.push_str(e.pick(&[
                "request ",
                "handler ",
                "cache ",
                "miss ",
                "retry ",
                "id=0x3f2a ",
            ]));
        }
        s.truncate(n);
        s
    };
    let wide = ['\u{4e16}', '\u{754c}', '\u{3042}', '\u{ac00}'];
    let emoji = ['\u{1f600}', '\u{1f44d}', '\u{1f680}', '\u{1f308}'];
    let pen = Pen::random(e, links);
    let plain = Pen::default();
    match kind {
        "c31" => print_text(
            W,
            &plain,
            &format!("{:09} {}", e.below(1 << 30), words(e, 90)),
        ),
        "log100" | "compiler" | "links_repeat" => {
            let n = 20 + e.below(81) as usize;
            print_text(W, &pen, &words(e, n))
        }
        "random100" | "hostile_sgr" | "hostile_links" | "truecolor" => {
            let mut rows = print_text(W, &pen, &ascii(e, 100));
            if kind == "hostile_sgr" {
                // A colour on every cell, spaces included.
                for row in &mut rows {
                    for col in 0..W {
                        row[Column(col)].bg = Color::Indexed(e.below(256) as u8);
                    }
                }
            }
            rows
        }
        "source" => {
            let n = e.below(121) as usize;
            print_text(W, &plain, &ascii(e, n))
        }
        "ls_color" | "links_ls" => {
            let mut names = Vec::new();
            for _ in 0..5 + e.below(4) {
                let n = 4 + e.below(12) as usize;
                names.push(words(e, n));
            }
            print_text(W, &pen, &names.join("  "))
        }
        "cjk" => print_text(
            W,
            &plain,
            &(0..40).map(|_| *e.pick(&wide)).collect::<String>(),
        ),
        "emoji" => print_text(
            W,
            &plain,
            &(0..40).map(|_| *e.pick(&emoji)).collect::<String>(),
        ),
        "emojiseq" => {
            let mut s = String::new();
            for _ in 0..40 {
                s.push(*e.pick(&emoji));
                s.push(*e.pick(&['\u{200d}', '\u{fe0f}', '\u{1f3fb}']));
            }
            print_text(W, &plain, &s)
        }
        "combining" => print_text(W, &plain, &"e\u{301}".repeat(80)),
        "padded" => {
            let n = 60 + e.below(40) as usize;
            print_text(W, &plain, &format!("{:<110}", words(e, n)))
        }
        "bshape" => {
            // Wrapped once, the continuation row then erased.
            let n = W + 1 + e.below(W as u64) as usize;
            let mut rows = print_text(W, &plain, &ascii(e, n));
            rows[1].reset(&Cell::default());
            rows
        }
        "deccara_wide" => {
            let mut rows = print_text(
                W,
                &plain,
                &format!("{:0>9} {}", e.below(1000), "\u{754c}".repeat(55)),
            );
            rows[0][Column(10)].flags.insert(Flags::BOLD);
            rows
        }
        "cjk_wrap" => {
            let n = e.below(7) as usize;
            let mut s = ascii(e, n);
            for _ in 0..150 + e.below(150) {
                s.push(*e.pick(&wide));
            }
            print_text(W, &pen, &s)
        }
        _ => unreachable!("{kind}"),
    }
}

const CORPORA: &[&str] = &[
    "c31",
    "log100",
    "random100",
    "source",
    "ls_color",
    "compiler",
    "truecolor",
    "cjk",
    "emoji",
    "emojiseq",
    "combining",
    "links_ls",
    "links_repeat",
    "hostile_sgr",
    "hostile_links",
    "padded",
    "bshape",
    "deccara_wide",
    "cjk_wrap",
];

/// Rows covering `[h, x)` at `w`, one row at a time, from a sorted list of
/// wide positions instead of runs.
fn rows_by_positions(wide: &[u64], h: u64, x: u64, w: u64) -> u64 {
    let (mut pos, mut rows) = (h, 0);
    while pos < x {
        let end = pos + w;
        pos = if wide.binary_search(&(end - 1)).is_ok() {
            end - 1
        } else {
            end
        };
        rows += 1;
    }
    rows
}

/// `rows_nat` from runs against a row-at-a-time walk over position lists,
/// on lines of each corpus kind at widths 2, 3, 7, 77, 119, 121 and 200,
/// from the line's start and from a trimmed front.
#[test]
fn rows_nat_from_runs_matches_position_lists_on_every_corpus() {
    const W: usize = 120;
    let links = link_pool();
    let mut lines = 0;
    for (i, kind) in CORPORA.iter().enumerate() {
        let mut e = Rng::new(i as u64);
        let mut rows = Vec::new();
        for _ in 0..seeds(40) {
            rows.extend(corpus_line(kind, &mut e, &links));
        }
        let (enc, decoded) = check_codec(&rows, W, &Caps::PRODUCT);
        for (l, d) in enc.lines.iter().zip(&decoded) {
            assert!(!l.irregular, "{kind}: an irregular line");
            let shape = d.shape(W as u32);
            let scanned = fuzzing::scan(&rows[l.rows.clone()], W, true);
            for w in [2u32, 3, 7, 77, 119, 121, 200] {
                for h in [0, shape.n / 3] {
                    let want =
                        rows_by_positions(&scanned.wide, h, scanned.n.max(h), u64::from(w)).max(1);
                    assert_eq!(
                        rewrap::rows_nat(&shape, h, w),
                        want,
                        "{kind} at {w} from {h}"
                    );
                }
            }
            lines += 1;
        }
    }
    assert!(lines >= CORPORA.len() * 30, "{lines} lines");
}

// -------------------------------------------------- 64-bit line positions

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
    let shape = huge(pre, pairs, post, w0, true);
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
        let next = rewrap::step(&shape, &st, w0, c);
        let a = Arith {
            pre,
            pairs,
            w: u64::from(c),
        };
        assert_eq!(next.k, a.rows_to(n), "rows after {w0} -> {c}");
        assert_eq!(next.l, ALL);
        assert!(rewrap::is_natural(&shape, &next, c));
        // Everything below the anchor moves by the change in rows.
        assert_eq!(
            rewrap::offset_delta(&shape, &st, w0, c, false, st.k),
            next.k as i64 - st.k as i64
        );
    }
    // Evicting more than `u32::MAX` cells from the front.
    let r = 9_000_000u64;
    let trimmed = rewrap::trim_front(&shape, &st, w0, r);
    assert_eq!(trimmed.h, r * u64::from(w0));
    assert!(trimmed.h > u64::from(u32::MAX));
    assert_eq!(trimmed.k, st.k - r);
    let next = rewrap::step(&shape, &trimmed, w0, 3);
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

/// Trivial records (plain ASCII single-run, multi-run SGR, linked ASCII with
/// extra storage, narrow multi-byte UTF-8, empty lines, and continuation
/// segments) round-trip exactly, and crafted trivial ASCII frames with missing
/// newlines, truncated text, or out-of-range attribute ids fail closed.
#[test]
fn trivial_ascii_decode_round_trips_and_fails_closed() {
    let width = 16;
    let link = Hyperlink::new(Some("a"), "https://example.test/a".into());
    let mut rows = Vec::new();

    // 1. Plain single-run ASCII.
    rows.extend(print_text(width, &Pen::default(), "hello world"));

    // 2. Multi-run SGR ASCII (two attributes on one line).
    let mut sgr_row = Row::new(width);
    for (i, ch) in "red_and_blue".chars().enumerate() {
        let mut c = cell(ch);
        c.fg = if i < 4 {
            Color::Named(NamedColor::Red)
        } else {
            Color::Named(NamedColor::Blue)
        };
        sgr_row[Column(i)] = c;
    }
    rows.push(sgr_row);

    // 3. Trivial ASCII with extra storage (hyperlink).
    let mut linked_row = Row::new(width);
    for (i, ch) in "click".chars().enumerate() {
        let mut c = cell(ch);
        c.set_hyperlink(Some(link.clone()));
        linked_row[Column(i)] = c;
    }
    rows.push(linked_row);

    // 4. Narrow multi-byte UTF-8 (trivial record, non-ASCII text).
    rows.extend(print_text(
        width,
        &Pen::default(),
        "caf\u{e9} \u{3a9} \u{416}",
    ));

    // 5. Empty line (`units == 0`).
    rows.push(Row::new(width));

    // 6. Wrapped ASCII line split across continuation segments (`cont = true`).
    rows.extend(print_text(width, &Pen::default(), &"a".repeat(width * 3)));

    let caps = Caps {
        seg_cells: width,
        ..Caps::PRODUCT
    };
    let (enc, _) = check_codec(&rows, width, &caps);
    assert!(!enc.blocks.is_empty());

    // Crafted malformed trivial ASCII blocks must fail closed.
    let mut b = BlockBuilder::new(width);
    b.begin_line();
    b.begin_record();
    b.push_cells(&rows[0][..], rows[0].occ, false);
    b.end_record(false, 0);
    let good = b.seal();
    let [(tl, td, tlz), (ll, ld, llz), (al, ad, alz)] = good.parts();
    assert!(codec::decode_block(&good).is_some());

    // Replace trailing `\n` with `'x'` in an uncompressed text frame.
    let mut raw_text = Vec::new();
    assert!(codec::text_frame(&good, &mut raw_text).is_some());
    assert_eq!(raw_text.last(), Some(&b'\n'));
    let mut bad_nl = raw_text.clone();
    *bad_nl.last_mut().unwrap() = b'x';
    let bad = codec::Block::from_parts(
        width as u32,
        good.records() as u32,
        [
            (bad_nl.len() as u32, bad_nl, false),
            (ll, ld.to_vec(), llz),
            (al, ad.to_vec(), alz),
        ],
        Vec::new(),
    );
    assert!(codec::decode_block(&bad).is_none());

    // Truncate text before the record's units finish.
    let short_text = raw_text[..raw_text.len() - 2].to_vec();
    let bad = codec::Block::from_parts(
        width as u32,
        good.records() as u32,
        [
            (short_text.len() as u32, short_text, false),
            (ll, ld.to_vec(), llz),
            (al, ad.to_vec(), alz),
        ],
        Vec::new(),
    );
    assert!(codec::decode_block(&bad).is_none());

    // Out-of-range attribute index in a single-run trivial ASCII record.
    let bad_attrs = vec![0u8, 0u8]; // 0 protos, record uses attr id 0.
    let bad = codec::Block::from_parts(
        width as u32,
        good.records() as u32,
        [
            (tl, td.to_vec(), tlz),
            (ll, ld.to_vec(), llz),
            (bad_attrs.len() as u32, bad_attrs, false),
        ],
        Vec::new(),
    );
    assert!(codec::decode_block(&bad).is_none());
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
