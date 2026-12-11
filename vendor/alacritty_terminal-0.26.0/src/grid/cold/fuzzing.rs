//! Entry points for the cold-line fuzz targets (see `fuzz/Cargo.toml`), and
//! the row generators and encode-and-check harness they share with the
//! tests.
//!
//! [`codec`] encodes rows that the input describes, printed lines and
//! arbitrary ones alike, under caps the input picks, then checks that every
//! block decodes to exactly the rows that went in, that the layout fields
//! and regularity flags match a scan of the rows, and that regular lines
//! rewrap as the grid's reflow loop rewraps them. [`decode`] feeds the
//! decoder blocks built from the input's bytes, or valid blocks whose frames
//! the input corrupts; it must fail closed and never panic.

use std::ops::Range;
use std::sync::Arc;

use crate::grid::Row;
use crate::index::Column;
use crate::term::cell::{Cell, CellExtra, Flags, Hyperlink};
use crate::vte::ansi::{Color, NamedColor, Rgb};

use super::codec::{self, Block, BlockBuilder, Caps, Decoded, NAMED, RecMeta};
use super::reference::{reflow_ref, reflow_ref_open};
use super::rewrap;
use super::shape::{Shape, shape_of};

/// A source of choices: a seeded generator in the tests, the input's bytes
/// in the fuzz targets.
pub(crate) trait Entropy {
    /// A number below `bound`, or 0 when `bound` is 0.
    fn below(&mut self, bound: u64) -> u64;

    /// True with probability `num / den`.
    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

/// xorshift64 from a SplitMix64-mixed seed, so every seed has its own
/// stream (`seed | 1` would give each even seed the next odd seed's).
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

#[cfg(test)]
impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)).max(1))
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[cfg(test)]
impl Entropy for Rng {
    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next_u64() % bound
        }
    }
}

/// The input's bytes as choices, as few as each takes; zeros once they run
/// out, so every generator below ends.
pub(crate) struct Bytes<'a> {
    data: &'a [u8],
}

impl<'a> Bytes<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn byte(&mut self) -> u8 {
        match self.data.split_first() {
            Some((&b, rest)) => {
                self.data = rest;
                b
            }
            None => 0,
        }
    }

    fn take(&mut self, n: usize) -> &'a [u8] {
        let (head, tail) = self.data.split_at(n.min(self.data.len()));
        self.data = tail;
        head
    }
}

impl Entropy for Bytes<'_> {
    fn below(&mut self, bound: u64) -> u64 {
        if bound <= 1 {
            return 0;
        }
        let mut v = 0u64;
        let mut span = 1u64;
        while span < bound {
            v = (v << 8) | u64::from(self.byte());
            span = span.saturating_mul(256);
        }
        v % bound
    }
}

// ------------------------------------------------------------- generators

const NARROW: &[char] = &[
    'a', 'b', 'z', '0', '9', '-', '(', '~', '\u{e9}', '\u{df}', '\u{3a9}', '\u{436}', '\u{2500}',
];
const WIDE: &[char] = &[
    '\u{4e16}',
    '\u{754c}',
    '\u{3042}',
    '\u{1f600}',
    '\u{1f44d}',
    '\u{ac00}',
];
const MARKS: &[char] = &[
    '\u{301}',
    '\u{308}',
    '\u{200d}',
    '\u{fe0f}',
    '\u{94d}',
    '\u{1f3fb}',
];

fn color(e: &mut impl Entropy) -> Color {
    match e.below(4) {
        0 => Color::Named(*e.pick(&NAMED)),
        1 => Color::Indexed(e.below(256) as u8),
        2 => Color::Spec(Rgb {
            r: e.below(256) as u8,
            g: e.below(256) as u8,
            b: e.below(256) as u8,
        }),
        _ => Color::Named(NamedColor::Foreground),
    }
}

/// Flags a pen (SGR, DECSCA, ...) can carry.
const PEN_FLAGS: [Flags; 15] = [
    Flags::INVERSE,
    Flags::BOLD,
    Flags::ITALIC,
    Flags::UNDERLINE,
    Flags::DIM,
    Flags::HIDDEN,
    Flags::STRIKEOUT,
    Flags::DOUBLE_UNDERLINE,
    Flags::UNDERCURL,
    Flags::DOTTED_UNDERLINE,
    Flags::DASHED_UNDERLINE,
    Flags::PROTECTED,
    Flags::PARTIAL_WRAPLINE,
    Flags::BLINK,
    Flags::OVERLINE,
];

/// Links for one generated case: some share an allocation, two are equal
/// in value but separate allocations, and one is the refused link.
pub(crate) fn link_pool() -> Vec<Hyperlink> {
    let a = Hyperlink::new(Some("a"), "https://example.test/a".into());
    let twin = Hyperlink::new(Some("a"), "https://example.test/a".into());
    let b = Hyperlink::new(None::<String>, "file:///tmp/b".into());
    vec![a.clone(), a, twin, b, Hyperlink::refused()]
}

/// The attributes a printer writes with.
#[derive(Clone)]
pub(crate) struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
    pub extra: Option<Arc<CellExtra>>,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
            extra: None,
        }
    }
}

impl Pen {
    pub(crate) fn random(e: &mut impl Entropy, links: &[Hyperlink]) -> Self {
        if e.chance(1, 3) {
            return Pen::default();
        }
        let mut flags = Flags::empty();
        for _ in 0..e.below(3) {
            flags.insert(*e.pick(&PEN_FLAGS));
        }
        let mut probe = Cell::default();
        if e.chance(1, 4) {
            probe.set_underline_color(Some(color(e)));
        }
        if !links.is_empty() && e.chance(1, 4) {
            probe.set_hyperlink(Some(e.pick(links).clone()));
        }
        if probe.extra.is_none() && e.chance(1, 16) {
            probe.extra = Some(Arc::new(CellExtra::default()));
        }
        Pen {
            fg: if e.chance(1, 2) {
                color(e)
            } else {
                Pen::default().fg
            },
            bg: if e.chance(1, 3) {
                color(e)
            } else {
                Pen::default().bg
            },
            flags,
            extra: probe.extra,
        }
    }

    pub(crate) fn cell(&self, c: char, flags: Flags) -> Cell {
        Cell {
            c,
            fg: self.fg,
            bg: self.bg,
            flags: self.flags | Flags::DRAWN | flags,
            extra: self.extra.clone(),
        }
    }
}

/// Prints a regular line the way the terminal does, wrapping at `width`.
struct Printer {
    width: usize,
    rows: Vec<Row<Cell>>,
    col: usize,
    /// The column of the last glyph written, for combining marks.
    last: Option<usize>,
}

impl Printer {
    fn new(width: usize) -> Self {
        Self {
            width,
            rows: vec![Row::new(width)],
            col: 0,
            last: None,
        }
    }

    fn wrap(&mut self) {
        let w = self.width;
        self.rows.last_mut().unwrap()[Column(w - 1)]
            .flags
            .insert(Flags::WRAPLINE);
        self.rows.push(Row::new(w));
        self.col = 0;
        self.last = None;
    }

    fn narrow(&mut self, cell: Cell) {
        if self.col == self.width {
            self.wrap();
        }
        let col = self.col;
        self.rows.last_mut().unwrap()[Column(col)] = cell;
        self.last = Some(col);
        self.col += 1;
    }

    fn wide(&mut self, pen: &Pen, c: char, grapheme: bool) {
        if self.width < 2 {
            return self.narrow(pen.cell(c, Flags::empty()));
        }
        if self.col == self.width {
            self.wrap();
        }
        if self.col + 1 == self.width {
            let col = self.col;
            self.rows.last_mut().unwrap()[Column(col)] =
                pen.cell(' ', Flags::LEADING_WIDE_CHAR_SPACER);
            self.col += 1;
            self.wrap();
        }
        let col = self.col;
        let extra = if grapheme {
            Flags::GRAPHEME
        } else {
            Flags::empty()
        };
        let row = self.rows.last_mut().unwrap();
        row[Column(col)] = pen.cell(c, Flags::WIDE_CHAR | extra);
        row[Column(col + 1)] = pen.cell(' ', Flags::WIDE_CHAR_SPACER);
        self.last = Some(col);
        self.col += 2;
    }

    fn mark(&mut self, m: char) {
        if let Some(col) = self.last {
            self.rows.last_mut().unwrap()[Column(col)].push_zerowidth(m);
        }
    }
}

/// What a generated line is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mix {
    /// Printed text only: lines the rewrap rule takes.
    #[cfg_attr(not(test), allow(dead_code))]
    Regular,
    /// Printed text, plus rows with layout flags anywhere.
    Any,
}

/// One printed line at `width`: narrow, wide and wide-at-the-edge
/// characters, combining marks (up to 30), tabs, typed and protected
/// spaces, pen changes with every colour kind, underline colours, links and
/// empty extra storage, then sometimes padding, an erased continuation row
/// or DECCARA on a wide cell alone.
pub(crate) fn printed_line(
    e: &mut impl Entropy,
    width: usize,
    links: &[Hyperlink],
) -> Vec<Row<Cell>> {
    let mut p = Printer::new(width);
    let mut pen = Pen::random(e, links);
    let glyphs = e.below(3 * width as u64 + 4);
    for _ in 0..glyphs {
        if e.chance(1, 8) {
            pen = Pen::random(e, links);
        }
        match e.below(16) {
            0..=6 => p.narrow(pen.cell(*e.pick(NARROW), Flags::empty())),
            7..=9 => p.wide(&pen, *e.pick(WIDE), e.chance(1, 4)),
            10 => p.narrow(pen.cell(' ', Flags::empty())),
            11 => p.narrow(pen.cell('\t', Flags::empty())),
            12 => {
                let most = if e.chance(1, 8) { 40 } else { 3 };
                for _ in 0..=e.below(most) {
                    p.mark(*e.pick(MARKS));
                }
            }
            13 => p.narrow(Cell {
                c: ' ',
                ..Cell::default()
            }),
            14 => p.narrow(pen.cell(e.pick(NARROW).to_ascii_uppercase(), Flags::GRAPHEME)),
            _ => p.narrow(pen.cell(*e.pick(NARROW), Flags::empty())),
        }
    }
    // Padding with typed spaces, as a program pads a table.
    if e.chance(1, 6) {
        let pad = Pen {
            flags: Flags::empty(),
            ..Pen::default()
        };
        for _ in 0..e.below(2 * width as u64) {
            p.narrow(pad.cell(' ', Flags::empty()));
        }
    }
    // DECCARA on a wide cell alone: its spacer keeps the old attributes.
    if e.chance(1, 4) {
        let wides: Vec<(usize, usize)> = p
            .rows
            .iter()
            .enumerate()
            .flat_map(|(r, row)| {
                (0..width)
                    .filter(move |&c| row[Column(c)].flags.contains(Flags::WIDE_CHAR))
                    .map(move |c| (r, c))
            })
            .collect();
        if !wides.is_empty() {
            let (r, c) = *e.pick(&wides);
            p.rows[r][Column(c)]
                .flags
                .insert(Flags::BOLD | Flags::ITALIC);
        }
    }
    // An erased continuation row: the line wrapped onto a row that EL 2
    // then cleared, so the row before still wraps.
    if e.chance(1, 6) {
        if p.col == width || p.rows.len() == 1 {
            p.wrap();
        }
        let bg = if e.chance(1, 2) {
            color(e)
        } else {
            Color::Named(NamedColor::Background)
        };
        p.rows.last_mut().unwrap().reset(&Cell {
            bg,
            ..Cell::default()
        });
    }
    p.rows
}

/// `text` printed with `pen` at `width`, as the terminal prints it: wide
/// characters take two cells (and wrap early at the edge), zero-width ones
/// join the cell before, and every other character takes one.
#[cfg(test)]
pub(crate) fn print_text(width: usize, pen: &Pen, text: &str) -> Vec<Row<Cell>> {
    use unicode_width::UnicodeWidthChar;
    let mut p = Printer::new(width);
    for c in text.chars() {
        match c.width() {
            Some(2) => p.wide(pen, c, false),
            Some(0) => p.mark(c),
            _ => p.narrow(pen.cell(c, Flags::empty())),
        }
    }
    p.rows
}

/// A row with any cells at all: layout flags anywhere, any characters,
/// up to 30 marks, links and extra storage shared or not.
pub(crate) fn arbitrary_row(e: &mut impl Entropy, width: usize, links: &[Hyperlink]) -> Row<Cell> {
    let mut row = Row::new(width);
    let pen = Pen::random(e, links);
    let used = e.below(width as u64 + 1) as usize;
    for col in 0..used {
        let c = match e.below(6) {
            0 => ' ',
            1 => *e.pick(WIDE),
            2 => char::from_u32(e.below(0x11_0000) as u32).unwrap_or('?'),
            3 => '\n',
            _ => *e.pick(NARROW),
        };
        let mut flags = Flags::from_bits_truncate(e.below(1 << 21) as u32);
        if e.chance(1, 2) {
            flags.remove(Flags::WRAPLINE | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER);
        }
        let mut cell = if e.chance(1, 2) {
            pen.cell(c, flags)
        } else {
            Cell {
                c,
                flags,
                ..Cell::default()
            }
        };
        let most = if e.chance(1, 4) { 33 } else { 2 };
        for _ in 0..e.below(most) {
            cell.push_zerowidth(*e.pick(MARKS));
        }
        row[Column(col)] = cell;
    }
    if e.chance(1, 2) {
        row[Column(width - 1)].flags.insert(Flags::WRAPLINE);
    }
    row
}

/// DCH on a row: cells after `at` move left, a blank enters at the end,
/// and the row's `WRAPLINE` moves with its cell.
fn delete_char(row: &mut Row<Cell>, at: usize) {
    let width = row.len();
    for col in at..width - 1 {
        row[Column(col)] = row[Column(col + 1)].clone();
    }
    row[Column(width - 1)] = Cell::default();
}

/// Rows of whole lines: printed ones, and with [`Mix::Any`] arbitrary rows
/// and printed lines edited by DCH.
pub(crate) fn rows(
    e: &mut impl Entropy,
    width: usize,
    lines: usize,
    mix: Mix,
    links: &[Hyperlink],
) -> Vec<Row<Cell>> {
    let mut out = Vec::new();
    for _ in 0..lines {
        match mix {
            Mix::Any if e.chance(1, 4) => {
                for _ in 0..=e.below(3) {
                    out.push(arbitrary_row(e, width, links));
                }
            }
            Mix::Any if e.chance(1, 6) => {
                let mut line = printed_line(e, width, links);
                let r = e.below(line.len() as u64) as usize;
                delete_char(&mut line[r], e.below(width as u64) as usize);
                out.extend(line);
            }
            _ => out.extend(printed_line(e, width, links)),
        }
    }
    out
}

// ----------------------------------------------------------- the harness

/// Where a line went: its records, as (block, record) pairs.
pub(crate) struct LineRecs {
    pub recs: Vec<(usize, usize)>,
    /// The rows that went in.
    pub rows: Range<usize>,
    /// The line ended (its last row does not wrap).
    pub complete: bool,
    /// What the encoder said about it.
    pub irregular: bool,
}

/// Rows encoded into blocks under `caps`, as the store will encode them.
pub(crate) struct Encoded {
    pub blocks: Vec<Block>,
    pub lines: Vec<LineRecs>,
}

/// Encode `rows` (whole rows at `width`, oldest first) as the store would:
/// a record per line or segment, a new block when one is full.
pub(crate) fn encode(rows: &[Row<Cell>], width: usize, caps: &Caps) -> Encoded {
    let mut out = Encoded {
        blocks: Vec::new(),
        lines: Vec::new(),
    };
    let mut b = BlockBuilder::new(width);
    let mut line: Option<LineRecs> = None;
    let mut rec_rows = 0u32;
    let mut rec_open = false;
    for (i, row) in rows.iter().enumerate() {
        let wraps = row[Column(width - 1)].flags.contains(Flags::WRAPLINE);
        let l = line.get_or_insert_with(|| {
            b.begin_line();
            LineRecs {
                recs: Vec::new(),
                rows: i..i,
                complete: false,
                irregular: false,
            }
        });
        if !rec_open {
            b.begin_record();
            rec_open = true;
            rec_rows = 0;
        }
        b.push_cells(&row[..], row.occ, wraps);
        rec_rows += 1;
        l.rows.end = i + 1;
        if !wraps || b.cut(caps) {
            let extra = if wraps {
                0
            } else {
                rec_rows - (b.rec_cells() as u32).div_ceil(width as u32).max(1)
            };
            b.end_record(wraps, extra);
            rec_open = false;
            l.recs.push((out.blocks.len(), b.records() - 1));
            if !wraps {
                l.complete = true;
                l.irregular = b.irregular();
                out.lines.push(line.take().unwrap());
            }
            if b.full(caps) {
                let carry = b.line_carry();
                let full = std::mem::replace(&mut b, BlockBuilder::new(width));
                out.blocks.push(full.seal());
                b.resume_line(carry);
            }
        }
    }
    if let Some(mut l) = line.take() {
        if rec_open {
            b.end_record(true, 0);
            l.recs.push((out.blocks.len(), b.records() - 1));
        }
        l.irregular = b.irregular();
        out.lines.push(l);
    }
    if !b.is_empty() {
        out.blocks.push(b.seal());
    }
    out
}

/// A decoded line: its records' metadata and written cells.
pub(crate) struct DecodedLine {
    pub recs: Vec<RecMeta>,
    /// Each record's cell map, as its own entries.
    pub maps: Vec<Vec<(u8, u32)>>,
    pub written: Vec<Cell>,
}

impl DecodedLine {
    pub(crate) fn shape(&self, w0: u32) -> Shape {
        let mut shape = Shape::new(w0);
        for (rec, map) in self.recs.iter().zip(&self.maps) {
            shape.push_record(rec, map);
        }
        shape
    }
}

/// Decode every block, failing loudly: these are blocks the encoder wrote.
pub(crate) fn decode_all(enc: &Encoded) -> Vec<DecodedLine> {
    let decoded: Vec<Decoded> = enc
        .blocks
        .iter()
        .map(|b| codec::decode_block(b).expect("a block the encoder wrote decodes"))
        .collect();
    enc.lines
        .iter()
        .map(|l| {
            let mut line = DecodedLine {
                recs: Vec::new(),
                maps: Vec::new(),
                written: Vec::new(),
            };
            for &(b, r) in &l.recs {
                let d = &decoded[b];
                let meta = d.layout.recs[r].clone();
                line.maps.push(d.layout.map[meta.map.clone()].to_vec());
                line.written.extend_from_slice(d.record(r));
                line.recs.push(meta);
            }
            line
        })
        .collect()
}

/// The rows a decoded line stands for, at its written width.
pub(crate) fn written_rows(line: &DecodedLine, width: usize, complete: bool) -> Vec<Row<Cell>> {
    let k: u64 = line.recs.iter().map(|m| m.rows(width)).sum();
    let mut rows = Vec::new();
    for r in 0..k as usize {
        let mut cells: Vec<Cell> = (r * width..(r + 1) * width)
            .map(|i| line.written.get(i).cloned().unwrap_or_default())
            .collect();
        if r + 1 < k as usize || !complete {
            cells[width - 1].flags.insert(Flags::WRAPLINE);
        }
        rows.push(Row::from_vec(cells, width));
    }
    rows
}

/// Whether two cells are the same, links compared by allocation.
pub(crate) fn same_cell(a: &Cell, b: &Cell) -> bool {
    a == b
        && match (a.hyperlink(), b.hyperlink()) {
            (Some(x), Some(y)) => x.allocation() == y.allocation(),
            (None, None) => true,
            _ => false,
        }
}

/// What a scan of a line's rows says its shape is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Scan {
    pub k0: u64,
    pub d: u64,
    pub n: u64,
    pub wide: Vec<u64>,
    /// (written position, reflow position of the wide character after it).
    pub leads: Vec<(u64, u64)>,
}

/// Scan a line's rows (whole rows at `width`) for its shape fields.
pub(crate) fn scan(rows: &[Row<Cell>], width: usize, complete: bool) -> Scan {
    let mut s = Scan {
        k0: rows.len() as u64,
        d: 0,
        n: 0,
        wide: Vec::new(),
        leads: Vec::new(),
    };
    let mut written = 0u64;
    for (r, row) in rows.iter().enumerate() {
        let wraps = r + 1 < rows.len() || !complete;
        let cells = &row[..];
        let end = codec::stored_end(cells, row.occ, wraps);
        for (i, cell) in cells[..end].iter().enumerate() {
            let row_end = wraps && i == width - 1;
            let strip = if row_end {
                Flags::WRAPLINE
            } else {
                Flags::empty()
            };
            let f = cell.flags;
            if f.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                && !f.contains(Flags::WIDE_CHAR)
                && row_end
            {
                s.leads.push((written, s.d));
                written += 1;
                continue;
            }
            if f.contains(Flags::WIDE_CHAR) {
                s.wide.push(s.d);
            }
            let mut probe = cell.clone();
            probe.flags.remove(strip);
            if !crate::grid::GridCell::is_empty(&probe) {
                s.n = s.d + 1;
            }
            s.d += 1;
            written += 1;
        }
    }
    s
}

/// The same fields from a shape.
pub(crate) fn scan_of(shape: &Shape) -> Scan {
    let mut wide = Vec::new();
    for r in shape.wide_runs() {
        wide.extend((0..r.count).map(|i| r.start + i * r.stride));
    }
    let mut leads = Vec::new();
    for r in shape.lead_runs() {
        leads.extend((0..r.count).map(|i| (r.written + i * r.step, r.x + i * (r.step - 1))));
    }
    Scan {
        k0: shape.k0,
        d: shape.d,
        n: shape.n,
        wide,
        leads,
    }
}

/// Whether a line's rows (whole rows at `w`) are regular: layout flags only
/// where printing and reflow put them (design section 5.3). A full scan,
/// against which the encoder's one-pass flags are checked.
pub(crate) fn is_regular(rows: &[Row<Cell>], w: usize, complete: bool) -> bool {
    let k = rows.len();
    for (r, row) in rows.iter().enumerate() {
        let cells = &row[..];
        if cells.len() != w {
            return false;
        }
        let wraps = r + 1 < k || !complete;
        for (c, cell) in cells.iter().enumerate() {
            let f = cell.flags;
            let row_end = c == w - 1;
            if f.contains(Flags::WRAPLINE) != (row_end && wraps) {
                return false;
            }
            if f.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                if !(row_end && wraps) || f.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER) {
                    return false;
                }
                if let Some(next) = rows.get(r + 1)
                    && !next[Column(0)].flags.contains(Flags::WIDE_CHAR)
                {
                    return false;
                }
            }
            if f.contains(Flags::WIDE_CHAR)
                && (f.contains(Flags::WIDE_CHAR_SPACER)
                    || c + 1 >= w
                    || !cells[c + 1].flags.contains(Flags::WIDE_CHAR_SPACER))
            {
                return false;
            }
            if f.contains(Flags::WIDE_CHAR_SPACER)
                && (c == 0 || !cells[c - 1].flags.contains(Flags::WIDE_CHAR))
            {
                return false;
            }
        }
    }
    true
}

/// Encode `rows`, decode them, and check everything the codec promises.
/// Returns the decoded lines for further checks.
pub(crate) fn check_codec(
    rows: &[Row<Cell>],
    width: usize,
    caps: &Caps,
) -> (Encoded, Vec<DecodedLine>) {
    let enc = encode(rows, width, caps);
    let lines = decode_all(&enc);
    for (l, d) in enc.lines.iter().zip(&lines) {
        let original = &rows[l.rows.clone()];
        let got = written_rows(d, width, l.complete);
        assert_eq!(got.len(), original.len(), "rows of a decoded line");
        for (r, (a, b)) in got.iter().zip(original).enumerate() {
            for col in 0..width {
                let (x, y) = (&a[Column(col)], &b[Column(col)]);
                assert!(
                    same_cell(x, y),
                    "row {r} column {col} differs: {x:?} vs {y:?}"
                );
            }
        }
        if l.complete {
            let scanned = scan(original, width, true);
            assert_eq!(
                scan_of(&d.shape(width as u32)),
                scanned,
                "layout fields against a scan"
            );
        }
        assert_eq!(
            l.irregular,
            !is_regular(original, width, l.complete),
            "regularity against a scan"
        );
    }
    for block in &enc.blocks {
        let mut text = Vec::new();
        codec::text_frame(block, &mut text).expect("a block's text decodes");
        assert!(std::str::from_utf8(&text).is_ok());
    }
    (enc, lines)
}

/// Every row of a line at width `w` in state `st` ([`rewrap::materialize`]).
pub(crate) fn rows_of(
    shape: &Shape,
    written: &[Cell],
    st: &rewrap::State,
    w: u32,
    open: bool,
) -> Vec<Row<Cell>> {
    let mut rows = Vec::new();
    let mut first = 0;
    // `count` is a `u32`: ask in pieces.
    while first < st.k {
        let count = (st.k - first).min(u64::from(u32::MAX)) as u32;
        rewrap::materialize(
            shape,
            written,
            st,
            w,
            open,
            Flags::empty(),
            first,
            count,
            &mut |r| rows.push(r),
        );
        first += u64::from(count);
    }
    rows
}

/// The written leading spacers a widening to `c` keeps, found one spacer
/// at a time: the first version of `survivors`, kept as the oracle for the
/// walk by runs ([`Shape::kept_leads`]).
pub(crate) fn survivors_by_spacer(
    shape: &Shape,
    st: &rewrap::State,
    c: u32,
    rows: u64,
) -> rewrap::SmallSet {
    let mut walk = shape.rows(st.h, c);
    let mut keep = Vec::new();
    let mut check = |x: u64| {
        if x <= st.h {
            return;
        }
        walk.seek(x);
        if walk.start == x && walk.index < rows && x - walk.prev == u64::from(c) - 1 {
            keep.push(x);
        }
    };
    if st.written {
        shape.lead_xs_after(st.h).for_each(&mut check);
    } else {
        st.alive.iter().for_each(&mut check);
    }
    keep.into_iter().collect()
}

/// The sum of the attribution of the last `below` rows.
pub(crate) fn attribution_below(attribution: &[i32], below: u64) -> i64 {
    let below = (below as usize).min(attribution.len());
    attribution[attribution.len() - below..]
        .iter()
        .map(|&a| i64::from(a))
        .sum()
}

/// Check [`rewrap::offset_delta`] against an attribution list for several
/// counts of rows below the anchor.
fn check_offsets(
    shape: &Shape,
    st: &rewrap::State,
    w: usize,
    c: usize,
    open: bool,
    attribution: &[i32],
) {
    let k = st.k;
    for below in [0, 1, 2, k / 2, k.saturating_sub(1), k, k + 3] {
        assert_eq!(
            rewrap::offset_delta(shape, st, w as u32, c as u32, open, below),
            attribution_below(attribution, below),
            "offset of {below} rows below the anchor, {w} -> {c}, open {open}"
        );
    }
}

/// Rewrap a complete regular line through `widths` with [`rewrap::step`]
/// and [`rewrap::materialize`], and check each step against
/// [`reflow_ref`] on the rows the step before gave: rows, row counts and
/// [`rewrap::offset_delta`] against the reference's attribution.
pub(crate) fn check_rewrap(
    line: &DecodedLine,
    original: &[Row<Cell>],
    w0: usize,
    widths: &[usize],
) {
    let shape = line.shape(w0 as u32);
    let mut st = rewrap::written_state(&shape);
    let mut rows = original.to_vec();
    let got = rows_of(&shape, &line.written, &st, w0 as u32, false);
    assert_eq!(got, rows, "the written state is the written rows");
    let mut w = w0;
    for &c in widths {
        if c == w || c < 2 {
            continue;
        }
        let next = rewrap::step(&shape, &st, w as u32, c as u32);
        if c > w {
            let want = survivors_by_spacer(&shape, &st, c as u32, next.k);
            assert_eq!(next.alive, want, "spacers kept, {w} -> {c}");
        }
        // A cut never falls before the line's last row ([`check_open`] and
        // `carry_cells` rely on it).
        assert!(
            next.l >= shape.boundary(next.h, next.k - 1, c as u32),
            "{next:?}"
        );
        let (want, attribution) = reflow_ref(rows, w, c);
        let got = rows_of(&shape, &line.written, &next, c as u32, false);
        assert_eq!(next.k as usize, want.len(), "rows after {w} -> {c}");
        assert_eq!(got.len(), want.len(), "materialized rows after {w} -> {c}");
        for (r, (a, b)) in got.iter().zip(&want).enumerate() {
            assert!(a == b, "row {r} after {w} -> {c}: {a:?} vs {b:?}");
        }
        check_offsets(&shape, &st, w, c, false, &attribution);
        rows = want;
        st = next;
        w = c;
    }
}

/// The carry as the grid's loop first uses it: when widening, the row's
/// wrap and a trailing leading spacer come off before the next row is
/// pulled in.
pub(crate) fn carry_used(mut carry: Vec<Cell>, widening: bool) -> Vec<Cell> {
    if widening && let Some(last) = carry.last_mut() {
        last.flags.remove(Flags::WRAPLINE);
        if last.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            carry.pop();
        }
    }
    carry
}

/// What [`check_open`] saw.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OpenSeen {
    pub steps: u64,
    pub cells: u64,
    pub spacers: u64,
    pub none: u64,
    /// Widenings that carried the whole cold part.
    pub emptied: u64,
}

/// Step the cold part of an open regular line (`cold`: its rows, all
/// wrapping) through `widths` with [`rewrap::step_open`], and check each
/// step against [`reflow_ref_open`]: the rows that stay cold, the carry
/// and the display-offset change.
pub(crate) fn check_open(
    line: &DecodedLine,
    cold: &[Row<Cell>],
    w0: usize,
    widths: &[usize],
) -> OpenSeen {
    let mut seen = OpenSeen::default();
    let shape = line.shape(w0 as u32);
    let mut st = rewrap::written_state(&shape);
    st.k = shape.k0;
    let mut rows = cold.to_vec();
    assert_eq!(rows_of(&shape, &line.written, &st, w0 as u32, true), rows);
    let mut w = w0;
    for &c in widths {
        if c == w || c < 2 {
            continue;
        }
        let (next, carry) = rewrap::step_open(&shape, &st, w as u32, c as u32);
        if c > w {
            let want = survivors_by_spacer(&shape, &st, c as u32, next.k + 1);
            assert_eq!(next.alive, want, "spacers kept, open, {w} -> {c}");
        }
        // Nor before the end of an open line's cold rows: no carried cell
        // is cut.
        assert!(
            next.l >= shape.boundary(next.h, next.k, c as u32),
            "{next:?}"
        );
        let (want, attribution, want_carry) = reflow_ref_open(rows, w, c);
        let got = rows_of(&shape, &line.written, &next, c as u32, true);
        assert_eq!(next.k as usize, want.len(), "rows after {w} -> {c}");
        for (r, (a, b)) in got.iter().zip(&want).enumerate() {
            assert!(a == b, "row {r} after {w} -> {c}: {a:?} vs {b:?}");
        }
        assert!(
            want_carry.len() < c && (carry.len() as usize) < c,
            "a carry is less than a row"
        );
        let cells = rewrap::carry_cells(&shape, &line.written, 0, &carry, c > w, Flags::empty());
        let (a, b) = (
            carry_used(cells, c > w),
            carry_used(want_carry.clone(), c > w),
        );
        assert_eq!(
            a.len(),
            b.len(),
            "carry {carry:?} after {w} -> {c}: {want_carry:?}"
        );
        for (x, y) in a.iter().zip(&b) {
            assert!(
                same_cell(x, y),
                "carry {carry:?} after {w} -> {c}: {x:?} vs {y:?}"
            );
        }
        assert_eq!(
            carry.is_empty(),
            want_carry.is_empty(),
            "carry {carry:?}: {want_carry:?}"
        );
        if c > w && want_carry.len() == 1 && carry_used(want_carry, true).is_empty() {
            assert_eq!(carry, rewrap::Carry::Spacer, "a lone spacer");
        }
        check_offsets(&shape, &st, w, c, true, &attribution);
        seen.steps += 1;
        match carry {
            rewrap::Carry::None => seen.none += 1,
            rewrap::Carry::Cells(_) => seen.cells += 1,
            rewrap::Carry::Spacer => seen.spacers += 1,
        }
        if next.k == 0 {
            seen.emptied += 1;
            break;
        }
        rows = want;
        st = next;
        w = c;
    }
    seen
}

// ---------------------------------------------------------- entry points

/// Caps the input picks: tiny ones, so segments cut and blocks seal often,
/// or the product's.
fn caps(e: &mut impl Entropy) -> Caps {
    if e.chance(1, 4) {
        return Caps::PRODUCT;
    }
    Caps {
        block_text: 1 + e.below(4096) as usize,
        block_attr: 1 + e.below(8192) as usize,
        block_layout: 1 + e.below(2048) as usize,
        block_records: 1 + e.below(64) as usize,
        seg_cells: 1 + e.below(1024) as usize,
        seg_text: 1 + e.below(1024) as usize,
    }
}

/// The `cold_codec` fuzz target: rows the input describes round-trip
/// exactly, their layout and regularity match a scan, and regular lines
/// rewrap as the grid's loop rewraps them.
pub fn codec(data: &[u8]) {
    let mut e = Bytes::new(data);
    let width = 1 + e.below(160) as usize;
    let caps = caps(&mut e);
    let links = link_pool();
    let lines = 1 + e.below(12) as usize;
    let mut rows = rows(&mut e, width, lines, Mix::Any, &links);
    // Sometimes the newest line is open: the first rows of a printed one.
    if e.chance(1, 2) {
        let line = printed_line(&mut e, width, &links);
        if line.len() >= 2 {
            let k = 1 + e.below(line.len() as u64 - 1) as usize;
            rows.extend_from_slice(&line[..k]);
        }
    }
    let (enc, decoded) = check_codec(&rows, width, &caps);
    if width < 2 {
        return;
    }
    let widths: Vec<usize> = (0..e.below(5)).map(|_| 2 + e.below(200) as usize).collect();
    for (l, d) in enc.lines.iter().zip(&decoded) {
        let original = &rows[l.rows.clone()];
        if l.irregular {
            continue;
        }
        if l.complete {
            check_rewrap(d, original, width, &widths);
        } else {
            check_open(d, original, width, &widths);
        }
    }
}

/// The `cold_decode` fuzz target: the decoder never panics, on blocks built
/// from the input's bytes or on valid blocks the input corrupts, and what
/// it accepts makes a shape every walk can take.
pub fn decode(data: &[u8]) {
    let mut e = Bytes::new(data);
    let links = link_pool();
    let block = if e.chance(1, 2) {
        let width = e.below(1 << 17) as u32;
        let records = e.below(1 << 18) as u32;
        let mut frames = Vec::new();
        for _ in 0..3 {
            let lz4 = e.chance(1, 2);
            let raw_len = e.below(1 << 26) as u32;
            let len = e.below(1 << 16) as usize;
            frames.push((raw_len, e.take(len).to_vec(), lz4));
        }
        let link_count = e.below(links.len() as u64 + 1) as usize;
        let frames: [(u32, Vec<u8>, bool); 3] = frames.try_into().unwrap();
        Block::from_parts(width, records, frames, links[..link_count].to_vec())
    } else {
        let width = 1 + e.below(64) as usize;
        let lines = 1 + e.below(4) as usize;
        let rows = rows(&mut e, width, lines, Mix::Any, &links);
        let enc = encode(&rows, width, &Caps::PRODUCT);
        let Some(block) = enc.blocks.into_iter().next() else {
            return;
        };
        corrupt(&mut e, &block)
    };
    let mut scratch = Vec::new();
    let _ = codec::text_frame(&block, &mut scratch);
    let layout = codec::parse_layout(&block, &mut scratch);
    let decoded = codec::decode_block(&block);
    if let Some(d) = &decoded {
        let total: usize = d.layout.recs.iter().map(|m| m.cells as usize).sum();
        assert_eq!(d.cells.len(), total);
        assert_eq!(layout.as_ref(), Some(&d.layout));
    }
    if let Some(layout) = layout {
        let shape = shape_of(&layout.recs, &layout.map, block.width() as u32);
        let cells = decoded.as_ref().map_or(&[][..], |d| &d.cells);
        let st = rewrap::written_state(&shape);
        for (w, c) in [(shape.w0.max(2), 2), (2, 3), (shape.w0.max(2), 200)] {
            for open in [false, true] {
                let (next, carry) = if open {
                    rewrap::step_open(&shape, &st, w, c)
                } else {
                    (rewrap::step(&shape, &st, w, c), rewrap::Carry::None)
                };
                let _ = rewrap::offset_delta(&shape, &st, w, c, open, st.k / 2);
                let _ = rewrap::trim_front(&shape, &next, c, next.k / 2);
                let _ = rewrap::rows_nat(&shape, 0, c);
                if carry.len() <= 512 {
                    let carried =
                        rewrap::carry_cells(&shape, cells, 0, &carry, c > w, Flags::empty());
                    assert_eq!(carried.len() as u64, carry.len());
                }
                if next.k <= 512 {
                    let out = rows_of(&shape, cells, &next, c, open);
                    assert_eq!(out.len() as u64, next.k);
                }
            }
        }
    }
}

/// A copy of `block` with the input's damage: to the stored frames, or to
/// the raw frames stored uncompressed, which reaches past LZ4's own checks.
fn corrupt(e: &mut Bytes<'_>, block: &Block) -> Block {
    let raw = e.chance(1, 2);
    let mut frames: Vec<(u32, Vec<u8>, bool)> = Vec::new();
    for (i, (raw_len, data, lz4)) in block.parts().into_iter().enumerate() {
        let mut bytes = if raw && lz4 {
            let mut out = vec![0; raw_len as usize];
            lz4_flex::block::decompress_into(data, &mut out).expect("a frame the encoder wrote");
            out
        } else {
            data.to_vec()
        };
        let mut lz4 = lz4 && !raw;
        let mut raw_len = if lz4 { raw_len } else { bytes.len() as u32 };
        if e.chance(1, 3) || i == 1 {
            for _ in 0..1 + e.below(4) {
                match e.below(6) {
                    0 if !bytes.is_empty() => {
                        let at = e.below(bytes.len() as u64) as usize;
                        bytes[at] ^= 1 << e.below(8);
                    }
                    1 if !bytes.is_empty() => {
                        let at = e.below(bytes.len() as u64) as usize;
                        bytes[at] = e.below(256) as u8;
                    }
                    2 => bytes.truncate(e.below(bytes.len() as u64 + 1) as usize),
                    3 => bytes.extend_from_slice(e.take(8)),
                    4 => raw_len = e.below(1 << 20) as u32,
                    _ => lz4 = !lz4,
                }
            }
            if !lz4 && e.chance(3, 4) {
                raw_len = bytes.len() as u32;
            }
        }
        frames.push((raw_len, bytes, lz4));
    }
    let frames: [(u32, Vec<u8>, bool); 3] = frames.try_into().unwrap();
    let records = if e.chance(1, 8) {
        e.below(64) as u32
    } else {
        block.records() as u32
    };
    let keep = if e.chance(1, 4) {
        e.below(block.links().len() as u64) as usize
    } else {
        block.links().len()
    };
    let links = block.links()[..keep].to_vec();
    Block::from_parts(block.width() as u32, records, frames, links)
}
