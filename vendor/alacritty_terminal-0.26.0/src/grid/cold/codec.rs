//! Format 2: how cold scrollback lines are stored (design section 5.2).
//!
//! A [`Block`] is immutable and holds *records*. A record is one segment of
//! a logical line: whole rows, at the width the block was written at. A
//! block keeps three frames, each LZ4-compressed when that makes it smaller:
//!
//! - **text**: each unit's scalars as UTF-8 (a cell's character, then its
//!   combining marks; a spacer whose character is a space adds nothing), and
//!   `\n` after a record that ends its line, so a line's text is one run;
//! - **layout**: per record a header byte, the cell map (or, when every cell
//!   is a narrow one-scalar unit, only the cell count) and the tail fields.
//!   This is all a resize reads;
//! - **attributes**: the block's interned attributes, then per record its
//!   attribute runs.
//!
//! A **link table** holds the cells' own [`Hyperlink`] allocations,
//! deduplicated by allocation, so decoding shares them and the per-terminal
//! link budget keeps charging each exactly once.
//!
//! Interior rows of a line are stored in full; its last row drops the
//! `Cell::default()` cells that end it. `WRAPLINE` at the end of every row
//! but a line's last is implied. Everything else round-trips exactly.
//!
//! Blocks are only ever ones Kettle wrote, in memory, but the decoder treats
//! them as untrusted: every varint, length, count, kind, table index and
//! UTF-8 boundary is checked, nothing it reads can make it panic, and it
//! allocates at most the declared raw frame sizes (each at most
//! [`MAX_FRAME_BYTES`]), per-record metadata for at most
//! [`MAX_BLOCK_RECORDS`] records and at most [`MAX_BLOCK_CELLS`] cells.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::term::cell::{
    Cell, CellExtra, Flags, HYPERLINK_OVERHEAD_BYTES, Hyperlink, MAX_ZEROWIDTH_PER_CELL,
};
use crate::vte::ansi::{Color, NamedColor, Rgb};

/// A narrow cell: any cell that is not one of the kinds below.
pub const K_NARROW: u8 = 0;
/// A `WIDE_CHAR` cell and the spacer printing leaves after it
/// ([`implied_spacer`]): two cells.
pub const K_WIDE: u8 = 1;
/// A `WIDE_CHAR` cell whose spacer is not the implied one (DECCARA on the
/// wide cell alone, say), or that has none. The spacer, if any, is the next
/// unit.
pub const K_WIDE_LONE: u8 = 2;
/// A `LEADING_WIDE_CHAR_SPACER` that ends a written row which wraps, kept
/// with its attributes. It takes no reflow position.
pub const K_LEAD: u8 = 3;

/// The widest row a block holds.
pub const MAX_WIDTH: usize = u16::MAX as usize;
/// The most records a block holds.
pub const MAX_BLOCK_RECORDS: usize = 1 << 17;
/// The most cells a block holds, leading spacers included.
pub const MAX_BLOCK_CELLS: usize = 1 << 19;
/// The largest raw (decompressed) frame.
pub const MAX_FRAME_BYTES: usize = 1 << 24;
/// The largest raw layout frame: the builder's ceiling plus the one row that
/// can pass it (at most six bytes of cell map per cell, and a header).
pub const MAX_LAYOUT_BYTES: usize = HARD_LAYOUT + MAX_WIDTH * 6 + 64;

// Ceilings `BlockBuilder::full` applies whatever the caps say, so that every
// block it seals decodes: a block can pass one only by the row that reached
// it, and one row adds at most `MAX_WIDTH` cells, 31 scalars of 4 bytes per
// cell of text and about 35 bytes per cell of attributes.
const HARD_RECORDS: usize = 1 << 16;
const HARD_CELLS: usize = 1 << 18;
const HARD_TEXT: usize = 1 << 22;
const HARD_ATTR: usize = 1 << 22;
const HARD_LAYOUT: usize = 1 << 20;

// Record header bits; a decoder refuses any other.
const H_TRIVIAL: u8 = 1;
const H_ONE_RUN: u8 = 2;
const H_CONT: u8 = 4;
const H_TAIL: u8 = 8;
const H_ALL: u8 = H_TRIVIAL | H_ONE_RUN | H_CONT | H_TAIL;

/// A cell-map tag holds a unit kind in bits 5 and 6 and its scalar count in
/// bits 0 to 4; a unit stores at most 1 + `MAX_ZEROWIDTH_PER_CELL` scalars.
const TAG_SCALARS: u8 = 0x1f;
const MAX_SCALARS: usize = 1 + MAX_ZEROWIDTH_PER_CELL;
const _: () = assert!(MAX_SCALARS <= TAG_SCALARS as usize);

/// The tag of a narrow one-scalar unit, the only kind a trivial map holds.
const TAG_PLAIN: u8 = 1;

/// An attribute key's flag bit for "extra storage present but empty"
/// (`Some(CellExtra::default())`, which is not equal to `None`).
const EXTRA_EMPTY: u32 = 1 << 31;
const _: () = assert!(Flags::all().bits() & EXTRA_EMPTY == 0);

const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);
/// Flags whose position is layout: cells carrying them take the slow path.
const LAYOUT: Flags = Flags::WIDE_CHAR.union(SPACERS).union(Flags::WRAPLINE);
/// Flags that make a blank cell count as content (`GridCell::is_empty`).
const VISIBLE_BLANK: Flags = Flags::INVERSE
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::STRIKEOUT)
    .union(Flags::OVERLINE)
    .union(Flags::WRAPLINE)
    .union(SPACERS)
    .union(Flags::PROTECTED);

/// When a block seals and a segment is cut. A block is full once its text
/// reaches `block_text` bytes, its attribute frame plus link table (each
/// link counted as id + URI + `HYPERLINK_OVERHEAD_BYTES`) reaches
/// `block_attr` bytes, its layout frame reaches `block_layout` bytes, or it
/// holds `block_records` records. The layout cap is for hostile rows: stray
/// spacers store no text, so a row of them grows the cell map alone. A
/// segment is
/// cut at the row that takes it to `seg_cells` cells or `seg_text` bytes of
/// text. Fixed ceilings apply above these (see [`BlockBuilder::full`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub block_text: usize,
    pub block_attr: usize,
    pub block_layout: usize,
    pub block_records: usize,
    pub seg_cells: usize,
    pub seg_text: usize,
}

impl Caps {
    /// The caps the product uses.
    pub const PRODUCT: Caps = Caps {
        block_text: 64 * 1024,
        block_attr: 256 * 1024,
        block_layout: 128 * 1024,
        block_records: 4096,
        seg_cells: 65_536,
        seg_text: 256 * 1024,
    };
}

// ---------------------------------------------------------------- varints

#[inline]
fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline]
fn varint_len(v: u64) -> usize {
    (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
}

/// A checked reader over a frame: every read fails closed.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn byte(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    /// A LEB128 varint of at most ten bytes that fits in 64 bits.
    fn varint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            let low = u64::from(b & 0x7f);
            if shift == 63 && low > 1 {
                return None;
            }
            v |= low << shift;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    /// A varint no greater than `max`.
    fn at_most(&mut self, max: u64) -> Option<u64> {
        self.varint().filter(|&v| v <= max)
    }

    fn u32(&mut self) -> Option<u32> {
        u32::try_from(self.varint()?).ok()
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

// ----------------------------------------------------------------- colours

pub(crate) const NAMED: [NamedColor; 29] = [
    NamedColor::Black,
    NamedColor::Red,
    NamedColor::Green,
    NamedColor::Yellow,
    NamedColor::Blue,
    NamedColor::Magenta,
    NamedColor::Cyan,
    NamedColor::White,
    NamedColor::BrightBlack,
    NamedColor::BrightRed,
    NamedColor::BrightGreen,
    NamedColor::BrightYellow,
    NamedColor::BrightBlue,
    NamedColor::BrightMagenta,
    NamedColor::BrightCyan,
    NamedColor::BrightWhite,
    NamedColor::Foreground,
    NamedColor::Background,
    NamedColor::Cursor,
    NamedColor::DimBlack,
    NamedColor::DimRed,
    NamedColor::DimGreen,
    NamedColor::DimYellow,
    NamedColor::DimBlue,
    NamedColor::DimMagenta,
    NamedColor::DimCyan,
    NamedColor::DimWhite,
    NamedColor::BrightForeground,
    NamedColor::DimForeground,
];

/// A named colour's index in [`NAMED`]; exhaustive, so a new colour stops
/// the build.
fn named_key(n: NamedColor) -> u32 {
    match n {
        NamedColor::Black => 0,
        NamedColor::Red => 1,
        NamedColor::Green => 2,
        NamedColor::Yellow => 3,
        NamedColor::Blue => 4,
        NamedColor::Magenta => 5,
        NamedColor::Cyan => 6,
        NamedColor::White => 7,
        NamedColor::BrightBlack => 8,
        NamedColor::BrightRed => 9,
        NamedColor::BrightGreen => 10,
        NamedColor::BrightYellow => 11,
        NamedColor::BrightBlue => 12,
        NamedColor::BrightMagenta => 13,
        NamedColor::BrightCyan => 14,
        NamedColor::BrightWhite => 15,
        NamedColor::Foreground => 16,
        NamedColor::Background => 17,
        NamedColor::Cursor => 18,
        NamedColor::DimBlack => 19,
        NamedColor::DimRed => 20,
        NamedColor::DimGreen => 21,
        NamedColor::DimYellow => 22,
        NamedColor::DimBlue => 23,
        NamedColor::DimMagenta => 24,
        NamedColor::DimCyan => 25,
        NamedColor::DimWhite => 26,
        NamedColor::BrightForeground => 27,
        NamedColor::DimForeground => 28,
    }
}

/// A colour as a key: named colours are 0 to 28, indexed ones `0x100 | i`,
/// RGB ones `0x0100_0000 | rgb`.
#[inline]
fn color_key(c: Color) -> u32 {
    match c {
        Color::Named(n) => named_key(n),
        Color::Indexed(i) => 0x100 | u32::from(i),
        Color::Spec(Rgb { r, g, b }) => {
            0x0100_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
        }
    }
}

fn color_from_key(k: u32) -> Option<Color> {
    match k >> 24 {
        0 => match k >> 8 {
            0 => NAMED.get(k as usize).map(|&n| Color::Named(n)),
            1 => Some(Color::Indexed(k as u8)),
            _ => None,
        },
        1 => Some(Color::Spec(Rgb {
            r: (k >> 16) as u8,
            g: (k >> 8) as u8,
            b: k as u8,
        })),
        _ => None,
    }
}

// -------------------------------------------------------------- attributes

/// An interned attribute: everything about a cell except its scalars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AttrKey {
    fg: u32,
    bg: u32,
    /// `Flags` bits, plus [`EXTRA_EMPTY`].
    flags: u32,
    /// Underline colour key + 1, or 0.
    ul: u32,
    /// Link table index + 1, or 0.
    link: u32,
}

impl AttrKey {
    fn encoded_len(&self) -> usize {
        [self.fg, self.bg, self.flags, self.ul, self.link]
            .iter()
            .map(|&v| varint_len(u64::from(v)))
            .sum()
    }
}

/// The spacer printing leaves after the wide character `wide`: its colours
/// and flags without `WIDE_CHAR` and `GRAPHEME`, with `WIDE_CHAR_SPACER`, a
/// space, and its underline colour and link (the same allocation).
pub fn implied_spacer(wide: &Cell) -> Cell {
    let mut flags = wide.flags;
    flags.remove(Flags::WIDE_CHAR | Flags::GRAPHEME);
    flags.insert(Flags::WIDE_CHAR_SPACER);
    let mut cell = Cell {
        c: ' ',
        fg: wide.fg,
        bg: wide.bg,
        flags,
        extra: None,
    };
    if wide.extra.is_some() {
        cell.set_underline_color(wide.underline_color());
        cell.set_hyperlink(wide.hyperlink());
    }
    cell
}

/// Whether `spacer`, without `strip`, is exactly [`implied_spacer`]`(wide)`.
fn is_implied_spacer(wide: &Cell, spacer: &Cell, strip: Flags) -> bool {
    let mut flags = wide.flags;
    flags.remove(Flags::WIDE_CHAR | Flags::GRAPHEME);
    flags.insert(Flags::WIDE_CHAR_SPACER);
    if spacer.c != ' '
        || spacer.fg != wide.fg
        || spacer.bg != wide.bg
        || spacer.flags.difference(strip) != flags
    {
        return false;
    }
    let (ul, link) = (wide.underline_color(), wide.hyperlink());
    match spacer.extra.as_deref() {
        None => ul.is_none() && link.is_none(),
        Some(_) => {
            spacer.zerowidth().is_none_or(<[char]>::is_empty)
                && (ul.is_some() || link.is_some())
                && spacer.underline_color() == ul
                && match (spacer.hyperlink(), link) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.allocation() == b.allocation(),
                    _ => false,
                }
        }
    }
}

/// `GridCell::is_empty` for `cell` without the flags in `strip`.
#[inline]
fn is_empty_without(cell: &Cell, strip: Flags) -> bool {
    (cell.c == ' ' || cell.c == '\t')
        && cell.bg == Color::Named(NamedColor::Background)
        && cell.fg == Color::Named(NamedColor::Foreground)
        && !cell.flags.difference(strip).intersects(VISIBLE_BLANK)
        && cell.zerowidth().is_none_or(<[char]>::is_empty)
}

/// Whether `cell` is `Cell::default()`.
#[inline]
fn is_default(cell: &Cell) -> bool {
    cell.c == ' '
        && cell.extra.is_none()
        && cell.flags.is_empty()
        && cell.fg == Color::Named(NamedColor::Foreground)
        && cell.bg == Color::Named(NamedColor::Background)
}

/// The cells of a row the encoder stores: all of them for a row that wraps,
/// and up to the last that is not `Cell::default()` for a line's last row.
/// Cells past `occ` all equal the last one (`Row::occ`).
#[inline]
pub(crate) fn stored_end(cells: &[Cell], occ: usize, wraps: bool) -> usize {
    let width = cells.len();
    if wraps {
        return width;
    }
    let mut end = width;
    if occ < width && cells.last().is_some_and(is_default) {
        end = occ;
    }
    while end > 0 && is_default(&cells[end - 1]) {
        end -= 1;
    }
    debug_assert!(
        cells[end..].iter().all(is_default),
        "a cell past `occ` is not default"
    );
    end
}

// ------------------------------------------------------------------ builder

/// What [`BlockBuilder::end_record`] reports about the record it closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecInfo {
    /// Stored cells, leading spacers included.
    pub cells: u64,
    /// Stored cells in reflow positions (without the leading spacers).
    pub reflow: u64,
    /// The reflow end of the record's last cell that is not
    /// `GridCell::is_empty` (ignoring implied wraps), or 0.
    pub nonempty: u64,
}

/// The regularity state of the line being encoded, to carry it into the
/// next block when a line goes on past a seal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineCarry {
    irregular: bool,
    prev_lead: bool,
}

impl LineCarry {
    /// The state of a line whose rows so far were `irregular`, and whose
    /// last row ended with a leading spacer (`prev_lead`).
    pub fn new(irregular: bool, prev_lead: bool) -> Self {
        Self {
            irregular,
            prev_lead,
        }
    }

    /// Whether the line so far is irregular.
    pub fn irregular(&self) -> bool {
        self.irregular
    }
}

#[derive(Clone, Copy)]
struct LastAttr {
    fg: Color,
    bg: Color,
    flags: Flags,
    /// The address of the cell's extra storage (0 for none).
    extra: usize,
    id: u32,
}

/// The open block: records are appended row by row.
///
/// A caller begins a line ([`BlockBuilder::begin_line`]) and a record, pushes
/// the line's rows, and ends the record at the line's last row
/// (`cont = false`) or when [`BlockBuilder::cut`] says the segment is long
/// enough (`cont = true`, then a new record goes on with the line). It seals
/// the block once [`BlockBuilder::full`] says so, between records.
#[derive(Clone)]
pub struct BlockBuilder {
    width: usize,
    text: Vec<u8>,
    layout: Vec<u8>,
    runs: Vec<u8>,
    attrs: Vec<AttrKey>,
    attr_ix: HashMap<AttrKey, u32>,
    attr_table_bytes: usize,
    links: Vec<Hyperlink>,
    link_ix: HashMap<usize, u32>,
    /// Per link, 1 + the ordinal of the last record that listed it.
    link_seen: Vec<usize>,
    link_bytes: usize,
    /// Closed records, and their cells.
    records: usize,
    cells: usize,
    // The open record.
    rec_open: bool,
    rec_units: u64,
    rec_cells: u64,
    rec_reflow: u64,
    rec_nonempty: u64,
    rec_text_start: usize,
    rec_map: Vec<(u8, u32)>,
    rec_trivial: bool,
    rec_runs: Vec<(u32, u32)>,
    rec_links: Vec<u32>,
    last_attr: Option<LastAttr>,
    // The line.
    irregular: bool,
    prev_lead: bool,
    /// The last row pushed holds a cell with a link.
    row_linked: bool,
}

impl BlockBuilder {
    /// An empty block for rows of `width` cells (1 to [`MAX_WIDTH`]).
    pub fn new(width: usize) -> Self {
        debug_assert!(
            (1..=MAX_WIDTH).contains(&width),
            "a block of {width} columns"
        );
        Self {
            width: width.clamp(1, MAX_WIDTH),
            text: Vec::new(),
            layout: Vec::new(),
            runs: Vec::new(),
            attrs: Vec::new(),
            attr_ix: HashMap::new(),
            attr_table_bytes: 0,
            links: Vec::new(),
            link_ix: HashMap::new(),
            link_seen: Vec::new(),
            link_bytes: 0,
            records: 0,
            cells: 0,
            rec_open: false,
            rec_units: 0,
            rec_cells: 0,
            rec_reflow: 0,
            rec_nonempty: 0,
            rec_text_start: 0,
            rec_map: Vec::new(),
            rec_trivial: true,
            rec_runs: Vec::new(),
            rec_links: Vec::new(),
            last_attr: None,
            irregular: false,
            prev_lead: false,
            row_linked: false,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Records, the open one included.
    pub fn records(&self) -> usize {
        self.records + usize::from(self.rec_open)
    }

    pub fn is_empty(&self) -> bool {
        self.records() == 0
    }

    /// Bytes of text so far.
    pub fn text_len(&self) -> usize {
        self.text.len()
    }

    /// Bytes the attribute frame and the link table hold so far.
    pub fn attr_len(&self) -> usize {
        self.attr_table_bytes + self.runs.len() + self.link_bytes + self.rec_runs.len() * 4
    }

    /// Bytes the layout frame holds so far, the open record's at most (a
    /// header, a count and six bytes per cell-map entry) included.
    pub fn layout_len(&self) -> usize {
        let open = if self.rec_open {
            12 + self.rec_map.len() * 6
        } else {
            0
        };
        self.layout.len() + open
    }

    /// Cells so far, the open record's included.
    pub fn cells(&self) -> usize {
        self.cells.saturating_add(self.rec_cells as usize)
    }

    /// Whether the block should seal: a cap or a fixed ceiling is reached.
    pub fn full(&self, caps: &Caps) -> bool {
        self.text.len() >= caps.block_text.min(HARD_TEXT)
            || self.attr_len() >= caps.block_attr.min(HARD_ATTR)
            || self.layout_len() >= caps.block_layout.min(HARD_LAYOUT)
            || self.records() >= caps.block_records.min(HARD_RECORDS)
            || self.cells() >= HARD_CELLS
    }

    /// Whether the open record should end here (`cont = true` if the line
    /// goes on): it reached a segment cap, or the block is full.
    pub fn cut(&self, caps: &Caps) -> bool {
        self.rec_cells() >= caps.seg_cells || self.rec_text() >= caps.seg_text || self.full(caps)
    }

    /// Cells in the open record.
    pub fn rec_cells(&self) -> usize {
        self.rec_cells as usize
    }

    /// Reflow cells in the open record (excluding leading spacers).
    pub(crate) fn rec_reflow(&self) -> u64 {
        self.rec_reflow
    }

    /// Bytes of text in the open record.
    pub fn rec_text(&self) -> usize {
        self.text.len() - self.rec_text_start
    }

    /// Whether the line so far is irregular (design section 5.3): a layout
    /// flag sits where printing and reflow never put one.
    pub fn irregular(&self) -> bool {
        self.irregular
    }

    /// The link table indices the last closed record uses, each once.
    pub fn record_links(&self) -> &[u32] {
        &self.rec_links
    }

    /// The link table so far.
    pub fn links(&self) -> &[Hyperlink] {
        &self.links
    }

    /// The table index of the link whose allocation is `allocation`
    /// ([`Hyperlink::allocation`]), if a cell pushed so far holds it.
    pub fn link_index(&self, allocation: usize) -> Option<u32> {
        self.link_ix.get(&allocation).copied()
    }

    /// Whether the last row pushed holds a cell with a link.
    pub fn row_linked(&self) -> bool {
        self.row_linked
    }

    /// Start a line: clears the regularity state.
    pub fn begin_line(&mut self) {
        self.irregular = false;
        self.prev_lead = false;
    }

    /// The line's regularity state, to go on with it in a new block.
    pub fn line_carry(&self) -> LineCarry {
        LineCarry {
            irregular: self.irregular,
            prev_lead: self.prev_lead,
        }
    }

    /// Go on with a line begun in another block.
    pub fn resume_line(&mut self, carry: LineCarry) {
        self.irregular = carry.irregular;
        self.prev_lead = carry.prev_lead;
    }

    pub fn begin_record(&mut self) {
        debug_assert!(!self.rec_open, "a record is already open");
        self.rec_open = true;
        self.rec_units = 0;
        self.rec_cells = 0;
        self.rec_reflow = 0;
        self.rec_nonempty = 0;
        self.rec_text_start = self.text.len();
        self.rec_map.clear();
        self.rec_trivial = true;
        self.rec_runs.clear();
        self.rec_links.clear();
    }

    fn intern_link(&mut self, link: &Hyperlink) -> u32 {
        self.row_linked = true;
        let key = link.allocation();
        let index = match self.link_ix.get(&key) {
            Some(&index) => index,
            None => {
                let index = self.links.len() as u32;
                self.link_bytes += link.id().len() + link.uri().len() + HYPERLINK_OVERHEAD_BYTES;
                self.links.push(link.clone());
                self.link_seen.push(0);
                self.link_ix.insert(key, index);
                index
            }
        };
        let stamp = self.records + 1;
        if self.link_seen[index as usize] != stamp {
            self.link_seen[index as usize] = stamp;
            self.rec_links.push(index);
        }
        index
    }

    fn intern(&mut self, key: AttrKey) -> u32 {
        if let Some(&id) = self.attr_ix.get(&key) {
            return id;
        }
        let id = self.attrs.len() as u32;
        self.attr_table_bytes += key.encoded_len();
        self.attrs.push(key);
        self.attr_ix.insert(key, id);
        id
    }

    /// The attribute of `cell` without the flags in `strip`. The last one
    /// is cached by the address of the cell's extra storage, which is only
    /// sound while that storage cannot be freed: the cache is dropped at the
    /// end of every row (another allocation may then take the address, or
    /// the same one may be changed in place).
    fn attr_of(&mut self, cell: &Cell, strip: Flags) -> u32 {
        let flags = cell.flags.difference(strip);
        let extra = cell.extra.as_ref().map_or(0, |e| Arc::as_ptr(e) as usize);
        if let Some(last) = &self.last_attr
            && last.fg == cell.fg
            && last.bg == cell.bg
            && last.flags == flags
            && last.extra == extra
        {
            return last.id;
        }
        let mut bits = flags.bits();
        let (mut ul, mut link) = (0, 0);
        if cell.extra.is_some() {
            ul = cell.underline_color().map_or(0, |c| color_key(c) + 1);
            if let Some(l) = cell.hyperlink() {
                link = self.intern_link(&l) + 1;
            }
            if ul == 0 && link == 0 && cell.zerowidth().is_none_or(<[char]>::is_empty) {
                bits |= EXTRA_EMPTY;
            }
        }
        let id = self.intern(AttrKey {
            fg: color_key(cell.fg),
            bg: color_key(cell.bg),
            flags: bits,
            ul,
            link,
        });
        self.last_attr = Some(LastAttr {
            fg: cell.fg,
            bg: cell.bg,
            flags,
            extra,
            id,
        });
        id
    }

    #[inline]
    fn push_unit(&mut self, kind: u8, nscalars: u8, attr: u32) {
        let tag = (kind << 5) | nscalars;
        if tag != TAG_PLAIN {
            self.rec_trivial = false;
        }
        match self.rec_map.last_mut() {
            Some((t, n)) if *t == tag && *n < u32::MAX => *n += 1,
            _ => self.rec_map.push((tag, 1)),
        }
        match self.rec_runs.last_mut() {
            Some((a, n)) if *a == attr && *n < u32::MAX => *n += 1,
            _ => self.rec_runs.push((attr, 1)),
        }
        self.rec_units += 1;
    }

    /// Append `cell`'s scalars to the text; returns how many.
    #[inline]
    fn push_scalars(&mut self, cell: &Cell) -> u8 {
        let marks = cell.zerowidth().unwrap_or(&[]);
        let marks = &marks[..marks.len().min(MAX_ZEROWIDTH_PER_CELL)];
        if marks.is_empty() {
            if cell.c == ' ' && cell.flags.intersects(SPACERS) {
                return 0;
            }
            if cell.c.is_ascii() {
                self.text.push(cell.c as u8);
                return 1;
            }
        }
        let mut buf = [0u8; 4];
        self.text
            .extend_from_slice(cell.c.encode_utf8(&mut buf).as_bytes());
        for &mark in marks {
            self.text
                .extend_from_slice(mark.encode_utf8(&mut buf).as_bytes());
        }
        1 + marks.len() as u8
    }

    /// Append one written row to the open record. `cells` is the whole row
    /// at the block's width; `occ` bounds the cells written since it was
    /// reset (`Row::occ`): cells past it all equal the last one. `wraps`:
    /// the row is not its line's last, so its last cell's `WRAPLINE` is
    /// layout and implied (the cell must carry it).
    ///
    /// A line's last row may also come as fewer cells, the ones a compact
    /// history row stores: every cell past them is `Cell::default()`, so it
    /// encodes exactly as the whole row would. A row that wraps never
    /// stores fewer, since its last cell carries `WRAPLINE`.
    pub fn push_cells(&mut self, cells: &[Cell], occ: usize, wraps: bool) {
        if cells.len() > self.width || (wraps && cells.len() != self.width) {
            debug_assert_eq!(cells.len(), self.width, "a row of another width");
            let mut row = cells[..cells.len().min(self.width)].to_vec();
            row.resize_with(self.width, Cell::default);
            return self.push_cells(&row, self.width, wraps);
        }
        debug_assert!(
            !wraps || cells[self.width - 1].flags.contains(Flags::WRAPLINE),
            "a row that wraps without WRAPLINE"
        );
        if !self.rec_open {
            debug_assert!(false, "push_cells without an open record");
            self.begin_record();
        }
        let width = self.width;
        let end = stored_end(cells, occ.min(cells.len()), wraps);
        self.row_linked = false;
        self.text.reserve(end + 1);
        if self.prev_lead
            && !cells
                .first()
                .is_some_and(|cell| cell.flags.contains(Flags::WIDE_CHAR))
        {
            self.irregular = true;
        }
        let mut i = 0;
        // The previous cell was a `WIDE_CHAR` stored as wide-alone, so a
        // spacer may follow.
        let mut prev_wide = false;
        while i < end {
            // A run of plain ASCII cells with the previous cell's attribute
            // and no extra storage: most of history, a byte each. The
            // attribute has no layout flags, so neither do cells equal to it.
            if !prev_wide
                && let Some(last) = self.last_attr
                && last.extra == 0
                && !last.flags.intersects(LAYOUT)
            {
                let blank_counts = last.fg != Color::Named(NamedColor::Foreground)
                    || last.bg != Color::Named(NamedColor::Background)
                    || last.flags.intersects(VISIBLE_BLANK);
                let run = &cells[i..end];
                let at = self.text.len();
                self.text.resize(at + run.len(), 0);
                let mut n = 0;
                for (byte, c) in self.text[at..].iter_mut().zip(run) {
                    // ASCII, and not a tab, which `GridCell::is_empty` takes
                    // for a blank.
                    let v = u32::from(c.c);
                    if c.flags != last.flags
                        || c.extra.is_some()
                        || v >= 0x80
                        || v == u32::from(b'\t')
                        || c.fg != last.fg
                        || c.bg != last.bg
                    {
                        break;
                    }
                    *byte = v as u8;
                    n += 1;
                }
                self.text.truncate(at + n);
                if n > 0 {
                    // Spaces with this attribute are blank unless it shows.
                    let content = if blank_counts {
                        n
                    } else {
                        self.text[at..]
                            .iter()
                            .rposition(|&b| b != b' ')
                            .map_or(0, |p| p + 1)
                    };
                    let nonempty = if content > 0 {
                        self.rec_reflow + content as u64
                    } else {
                        self.rec_nonempty
                    };
                    self.push_plain_run(n as u64, last.id, nonempty);
                    i += n;
                }
                if i >= end {
                    break;
                }
            }
            let cell = &cells[i];
            let row_end = wraps && i == width - 1;
            let strip = if row_end {
                Flags::WRAPLINE
            } else {
                Flags::empty()
            };
            let f = cell.flags;
            // Layout flags only where printing and reflow put them.
            if f.intersects(Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER)
                && (!row_end
                    || f.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                        && f.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER))
            {
                self.irregular = true;
            }
            if f.contains(Flags::WIDE_CHAR_SPACER) && !prev_wide {
                self.irregular = true;
            }
            prev_wide = false;
            let reflow_pos = self.rec_reflow;
            if f.contains(Flags::WIDE_CHAR) {
                if f.contains(Flags::WIDE_CHAR_SPACER) {
                    self.irregular = true;
                }
                if i + 1 < end && cells[i + 1].flags.contains(Flags::WIDE_CHAR_SPACER) {
                    let next_strip = if wraps && i + 1 == width - 1 {
                        Flags::WRAPLINE
                    } else {
                        Flags::empty()
                    };
                    if is_implied_spacer(cell, &cells[i + 1], next_strip) {
                        let n = self.push_scalars(cell);
                        let attr = self.attr_of(cell, strip);
                        self.push_unit(K_WIDE, n, attr);
                        self.rec_cells += 2;
                        self.rec_reflow += 2;
                        self.rec_nonempty = reflow_pos + 2;
                        i += 2;
                        continue;
                    }
                    prev_wide = true;
                } else {
                    self.irregular = true;
                }
            }
            let kind = if f.contains(Flags::WIDE_CHAR) {
                K_WIDE_LONE
            } else if f.contains(Flags::LEADING_WIDE_CHAR_SPACER) && row_end {
                K_LEAD
            } else {
                K_NARROW
            };
            let n = self.push_scalars(cell);
            let attr = self.attr_of(cell, strip);
            self.push_unit(kind, n, attr);
            self.rec_cells += 1;
            if kind != K_LEAD {
                self.rec_reflow += 1;
                if !is_empty_without(cell, strip) {
                    self.rec_nonempty = reflow_pos + 1;
                }
            }
            i += 1;
        }
        self.prev_lead = wraps
            && cells[width - 1]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER);
        // The cache compares extra storage by address; once this row's cells
        // can be freed or changed, another allocation may take the address.
        if self.last_attr.is_some_and(|l| l.extra != 0) {
            self.last_attr = None;
        }
    }

    /// `n` narrow one-scalar units with attribute `id`, already in the text.
    #[inline]
    fn push_plain_run(&mut self, n: u64, id: u32, nonempty: u64) {
        self.rec_nonempty = nonempty;
        let mut left = n;
        while left > 0 {
            match self.rec_map.last_mut() {
                Some((t, c)) if *t == TAG_PLAIN && *c < u32::MAX => {
                    let add = left.min(u64::from(u32::MAX - *c));
                    *c += add as u32;
                    left -= add;
                }
                _ => self.rec_map.push((TAG_PLAIN, 0)),
            }
        }
        let mut left = n;
        while left > 0 {
            match self.rec_runs.last_mut() {
                Some((a, c)) if *a == id && *c < u32::MAX => {
                    let add = left.min(u64::from(u32::MAX - *c));
                    *c += add as u32;
                    left -= add;
                }
                _ => self.rec_runs.push((id, 0)),
            }
        }
        self.rec_units += n;
        self.rec_cells += n;
        self.rec_reflow += n;
    }

    /// Close the open record. `cont`: the line goes on in the next record.
    /// `extra_rows`: for a line's last record, its written rows beyond
    /// `max(1, ceil(cells / width))`, which is 1 for an erased
    /// continuation row and 0 otherwise.
    pub fn end_record(&mut self, cont: bool, extra_rows: u32) -> RecInfo {
        if !self.rec_open {
            debug_assert!(false, "end_record without an open record");
            self.begin_record();
        }
        self.rec_open = false;
        // Interior rows are stored in full, so only the last row can be
        // blank past the stored cells.
        debug_assert!(extra_rows <= 1, "{extra_rows} extra rows");
        let mut layout = std::mem::take(&mut self.layout);
        let mut runs = std::mem::take(&mut self.runs);
        self.write_record(&mut layout, &mut runs, cont, extra_rows);
        self.layout = layout;
        self.runs = runs;
        if !cont {
            self.text.push(b'\n');
        }
        self.records += 1;
        self.cells = self.cells.saturating_add(self.rec_cells as usize);
        let info = RecInfo {
            cells: self.rec_cells,
            reflow: self.rec_reflow,
            nonempty: self.rec_nonempty,
        };
        // The record now counts in the block's totals, so the open-record
        // counts start again: `cells`, `attr_len` and `rec_text` count it
        // once between here and the next `begin_record`.
        self.rec_cells = 0;
        self.rec_runs.clear();
        self.rec_text_start = self.text.len();
        info
    }

    /// Append the open record's layout entry and attribute runs.
    fn write_record(&self, layout: &mut Vec<u8>, runs: &mut Vec<u8>, cont: bool, extra_rows: u32) {
        let extra_rows = if cont { 0 } else { extra_rows.min(1) };
        let tail_empty = self.rec_reflow - self.rec_nonempty;
        let one_run = self.rec_runs.len() <= 1;
        let mut header = 0;
        if self.rec_trivial {
            header |= H_TRIVIAL;
        }
        if one_run {
            header |= H_ONE_RUN;
        }
        if cont {
            header |= H_CONT;
        }
        if tail_empty != 0 || extra_rows != 0 {
            header |= H_TAIL;
        }
        layout.push(header);
        if self.rec_trivial {
            put_varint(layout, self.rec_units);
        } else {
            put_varint(layout, self.rec_map.len() as u64);
            for &(tag, n) in &self.rec_map {
                layout.push(tag);
                put_varint(layout, u64::from(n));
            }
        }
        if header & H_TAIL != 0 {
            put_varint(layout, tail_empty);
            put_varint(layout, u64::from(extra_rows));
        }
        if one_run {
            put_varint(runs, u64::from(self.rec_runs.first().map_or(0, |r| r.0)));
        } else {
            put_varint(runs, self.rec_runs.len() as u64);
            for &(a, n) in &self.rec_runs {
                put_varint(runs, u64::from(a));
                put_varint(runs, u64::from(n));
            }
        }
    }

    /// The attribute frame: the table, then every record's runs.
    fn attr_frame(&self) -> Vec<u8> {
        self.attr_frame_with(&self.runs)
    }

    /// The attribute frame with `runs` as every record's runs.
    fn attr_frame_with(&self, runs: &[u8]) -> Vec<u8> {
        let mut attr = Vec::with_capacity(self.attr_table_bytes + runs.len() + 4);
        put_varint(&mut attr, self.attrs.len() as u64);
        for a in &self.attrs {
            for v in [a.fg, a.bg, a.flags, a.ul, a.link] {
                put_varint(&mut attr, u64::from(v));
            }
        }
        attr.extend_from_slice(runs);
        attr
    }

    /// Seal the block: each frame LZ4-compressed when that makes it smaller.
    /// A record still open is closed as a segment that goes on.
    pub fn seal(mut self) -> Block {
        if self.rec_open {
            debug_assert!(false, "sealing an open record");
            self.end_record(true, 0);
        }
        let attrs = self.attr_frame();
        Block {
            width: self.width as u32,
            records: self.records as u32,
            text: Frame::pack(&self.text, true),
            layout: Frame::pack(&self.layout, true),
            attrs: Frame::pack(&attrs, true),
            links: self.links.into_boxed_slice(),
        }
    }

    /// The closed records so far as an uncompressed block, for reading the
    /// open block without sealing it.
    pub fn peek(&self) -> Block {
        let text_end = if self.rec_open {
            self.rec_text_start
        } else {
            self.text.len()
        };
        Block {
            width: self.width as u32,
            records: self.records as u32,
            text: Frame::pack(&self.text[..text_end], false),
            layout: Frame::pack(&self.layout, false),
            attrs: Frame::pack(&self.attr_frame(), false),
            links: self.links.clone().into_boxed_slice(),
        }
    }

    /// The layout of every row pushed so far, as [`BlockBuilder::peek_all`]
    /// would give it, without copying the text and attributes.
    pub fn peek_layout(&self) -> Option<Layout> {
        let mut records = self.records;
        if !self.rec_open {
            return parse_layout_bytes(&self.layout, records, self.width);
        }
        let mut layout = self.layout.clone();
        let mut runs = Vec::new();
        self.write_record(&mut layout, &mut runs, true, 0);
        records += 1;
        parse_layout_bytes(&layout, records, self.width)
    }

    /// Every row pushed so far as an uncompressed block: the closed records
    /// and, if a record is open, that record closed as a segment that goes
    /// on. Its rows are whole rows, so it is a valid record. The block holds
    /// no links: decode it with [`decode_block_with`] and the table
    /// [`BlockBuilder::links`].
    pub fn peek_all(&self) -> Block {
        let mut layout = self.layout.clone();
        let mut runs = self.runs.clone();
        let mut records = self.records;
        if self.rec_open {
            self.write_record(&mut layout, &mut runs, true, 0);
            records += 1;
        }
        Block {
            width: self.width as u32,
            records: records as u32,
            text: Frame::pack(&self.text, false),
            layout: Frame::pack(&layout, false),
            attrs: Frame::pack(&self.attr_frame_with(&runs), false),
            links: Box::default(),
        }
    }
}

// ------------------------------------------------------------------- frames

#[derive(Clone, Debug)]
struct Frame {
    /// Bytes once decompressed.
    raw_len: u32,
    data: Box<[u8]>,
    lz4: bool,
}

impl Frame {
    fn pack(raw: &[u8], compress: bool) -> Frame {
        debug_assert!(
            raw.len() <= MAX_FRAME_BYTES,
            "a frame of {} bytes",
            raw.len()
        );
        if compress && !raw.is_empty() {
            let packed = lz4_flex::block::compress(raw);
            if packed.len() < raw.len() {
                return Frame {
                    raw_len: raw.len() as u32,
                    data: packed.into_boxed_slice(),
                    lz4: true,
                };
            }
        }
        Frame {
            raw_len: raw.len() as u32,
            data: raw.into(),
            lz4: false,
        }
    }

    /// Decompress into `out` (cleared first); fails closed.
    fn unpack_into(&self, out: &mut Vec<u8>) -> Option<()> {
        out.clear();
        let raw_len = self.raw_len as usize;
        if raw_len > MAX_FRAME_BYTES {
            return None;
        }
        if self.lz4 {
            // Zeroed, so nothing from an earlier frame can show through.
            out.resize(raw_len, 0);
            match lz4_flex::block::decompress_into(&self.data, out) {
                Ok(n) if n == raw_len => Some(()),
                _ => {
                    out.clear();
                    None
                }
            }
        } else if self.data.len() == raw_len {
            out.extend_from_slice(&self.data);
            Some(())
        } else {
            None
        }
    }
}

/// A sealed block.
#[derive(Clone, Debug)]
pub struct Block {
    width: u32,
    records: u32,
    text: Frame,
    layout: Frame,
    attrs: Frame,
    links: Box<[Hyperlink]>,
}

impl Block {
    /// The width the block's rows were written at.
    pub fn width(&self) -> usize {
        self.width as usize
    }

    pub fn records(&self) -> usize {
        self.records as usize
    }

    /// The cells' links, by table index.
    pub fn links(&self) -> &[Hyperlink] {
        &self.links
    }

    /// Take the link table out of the block, to keep it beside the block
    /// where entries can be dropped once no live record uses them. Decode
    /// the block with [`decode_block_with`] afterwards.
    pub fn take_links(&mut self) -> Vec<Hyperlink> {
        std::mem::take(&mut self.links).into_vec()
    }

    /// Bytes the frames hold, as stored.
    pub fn frame_bytes(&self) -> usize {
        self.text.data.len() + self.layout.data.len() + self.attrs.data.len()
    }

    /// Bytes of text, decompressed.
    pub fn text_len(&self) -> usize {
        self.text.raw_len as usize
    }

    /// Whether each frame (text, layout, attributes) is LZ4-compressed.
    pub fn compressed(&self) -> [bool; 3] {
        [self.text.lz4, self.layout.lz4, self.attrs.lz4]
    }

    /// A block from parts that need not make sense, for the decoder's fuzz
    /// target. `frames` are (raw length, data, LZ4) for text, layout and
    /// attributes.
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn from_parts(
        width: u32,
        records: u32,
        frames: [(u32, Vec<u8>, bool); 3],
        links: Vec<Hyperlink>,
    ) -> Block {
        let [text, layout, attrs] = frames.map(|(raw_len, data, lz4)| Frame {
            raw_len,
            data: data.into(),
            lz4,
        });
        Block {
            width,
            records,
            text,
            layout,
            attrs,
            links: links.into(),
        }
    }

    /// The frames as stored, for the decoder's fuzz target.
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn parts(&self) -> [(u32, &[u8], bool); 3] {
        [&self.text, &self.layout, &self.attrs].map(|f| (f.raw_len, &f.data[..], f.lz4))
    }
}

// ------------------------------------------------------------------ decode

/// A record's layout, read from the layout frame alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecMeta {
    /// The line goes on in the next record.
    pub cont: bool,
    /// One attribute run.
    pub one_run: bool,
    /// Every unit is a narrow one-scalar cell.
    pub trivial: bool,
    pub units: u32,
    /// Stored cells, leading spacers included.
    pub cells: u32,
    /// Leading spacers ([`K_LEAD`] units).
    pub leads: u32,
    /// Stored cells after the record's last cell that is not
    /// `GridCell::is_empty`, in reflow positions.
    pub tail_empty: u32,
    /// For a line's last record, written rows beyond
    /// `max(1, ceil(cells / width))`: 1 when the last row is blank past
    /// the stored cells (an erased continuation row), else 0.
    pub extra_rows: u32,
    /// Entries in [`Layout::map`].
    pub map: Range<usize>,
    /// Index of the record's first cell in [`Decoded::cells`].
    pub start: usize,
}

impl RecMeta {
    /// Stored cells in reflow positions.
    pub fn reflow(&self) -> u32 {
        self.cells - self.leads
    }

    /// The reflow end of the last cell that is not empty, or 0.
    pub fn nonempty(&self) -> u32 {
        self.reflow() - self.tail_empty
    }

    /// Rows at the written width `width`.
    pub fn rows(&self, width: usize) -> u64 {
        let (cells, width) = (u64::from(self.cells), width.max(1) as u64);
        if self.cont {
            cells / width
        } else {
            cells.div_ceil(width).max(1) + u64::from(self.extra_rows)
        }
    }
}

/// A block's layout frame, parsed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub recs: Vec<RecMeta>,
    /// Cell-map entries: (tag, units). A tag holds the kind in bits 5 and 6
    /// and the scalars per unit in bits 0 to 4.
    pub map: Vec<(u8, u32)>,
}

/// The kind of a cell-map tag.
#[inline]
pub fn tag_kind(tag: u8) -> u8 {
    tag >> 5
}

/// The scalars per unit of a cell-map tag.
#[inline]
pub fn tag_scalars(tag: u8) -> u8 {
    tag & TAG_SCALARS
}

/// Parse a block's layout frame (decompressed into `scratch`). Fails closed.
pub fn parse_layout(block: &Block, scratch: &mut Vec<u8>) -> Option<Layout> {
    if block.width == 0
        || block.width as usize > MAX_WIDTH
        || block.layout.raw_len as usize > MAX_LAYOUT_BYTES
    {
        return None;
    }
    block.layout.unpack_into(scratch)?;
    parse_layout_bytes(scratch, block.records as usize, block.width as usize)
}

/// Recount the rows of every live record in `block` directly from its
/// decompressed layout bytes without building a [`Layout`] or per-line
/// [`super::shape::Shape`] for ordinary natural lines.
///
/// The caller must guarantee that `block` holds no irregular lines, no stored
/// states, no cut records, no link uses to prune, no open newest line, and
/// does not straddle the view's bottom edge. Returns `Err(())` when any live
/// record continues (`cont = true`) or the layout is malformed, leaving
/// `new_states` cleared so the caller can take the general path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recount_layout_fast(
    block: &Block,
    live: Range<u32>,
    from: u32,
    to: u32,
    block_written: bool,
    scratch: &mut Vec<u8>,
    shape_scratch: &mut super::shape::Shape,
    new_states: &mut Vec<(u32, super::rewrap::State)>,
) -> Result<u64, ()> {
    new_states.clear();
    let res = recount_layout_fast_inner(
        block,
        live,
        from,
        to,
        block_written,
        scratch,
        shape_scratch,
        new_states,
    );
    if res.is_err() {
        new_states.clear();
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn recount_layout_fast_inner(
    block: &Block,
    live: Range<u32>,
    from: u32,
    to: u32,
    block_written: bool,
    scratch: &mut Vec<u8>,
    shape_scratch: &mut super::shape::Shape,
    new_states: &mut Vec<(u32, super::rewrap::State)>,
) -> Result<u64, ()> {
    if from < 2
        || to < 2
        || block.width == 0
        || block.width as usize > MAX_WIDTH
        || block.layout.raw_len as usize > MAX_LAYOUT_BYTES
    {
        return Err(());
    }
    block.layout.unpack_into(scratch).ok_or(())?;
    let records = block.records as usize;
    if records > MAX_BLOCK_RECORDS
        || records > scratch.len() / 2
        || live.end as usize > records
        || live.start > live.end
    {
        return Err(());
    }
    let mut r = Reader::new(scratch);
    let mut total_cells = 0usize;
    let c = u64::from(to.max(1));
    let per_row = c / 2;
    let c_even = c % 2 == 0;
    let widening = to > from;
    let mut total_rows = 0u64;

    for rec_idx in 0..records {
        let header = r.byte().ok_or(())?;
        if header & !H_ALL != 0 {
            return Err(());
        }
        let trivial = header & H_TRIVIAL != 0;
        let cont = header & H_CONT != 0;
        let has_tail = header & H_TAIL != 0;
        let room = (MAX_BLOCK_CELLS - total_cells) as u64;
        let is_live = rec_idx >= live.start as usize && rec_idx < live.end as usize;

        if is_live && cont {
            return Err(());
        }

        if !is_live {
            let mut cells = 0u64;
            let mut leads = 0u64;
            if trivial {
                let units = r.at_most(room).ok_or(())?;
                cells = units;
            } else {
                let entries = r.varint().ok_or(())?;
                if entries > (r.remaining() / 2) as u64 {
                    return Err(());
                }
                for _ in 0..entries {
                    let tag = r.byte().ok_or(())?;
                    if tag & 0x80 != 0 {
                        return Err(());
                    }
                    let count = r.at_most(room).ok_or(())?;
                    if count == 0 {
                        return Err(());
                    }
                    let kind = tag_kind(tag);
                    let w = if kind == K_WIDE { 2 } else { 1 };
                    cells += count * w;
                    if cells > room {
                        return Err(());
                    }
                    if kind == K_LEAD {
                        leads += count;
                    }
                }
            }
            if has_tail {
                let reflow = cells - leads;
                let _ = r.at_most(reflow).ok_or(())?;
                let extra = r.at_most(1).ok_or(())?;
                if cont && extra != 0 {
                    return Err(());
                }
            }
            if cont && cells as usize % block.width as usize != 0 {
                return Err(());
            }
            total_cells += cells as usize;
            continue;
        }

        if has_tail {
            shape_scratch.clear(block.width);
            let mut cells = 0u64;
            let mut leads = 0u64;
            if trivial {
                let units = r.at_most(room).ok_or(())?;
                cells = units;
                shape_scratch.push_units(K_NARROW, units);
            } else {
                let entries = r.varint().ok_or(())?;
                if entries > (r.remaining() / 2) as u64 {
                    return Err(());
                }
                for _ in 0..entries {
                    let tag = r.byte().ok_or(())?;
                    if tag & 0x80 != 0 {
                        return Err(());
                    }
                    let count = r.at_most(room).ok_or(())?;
                    if count == 0 {
                        return Err(());
                    }
                    let kind = tag_kind(tag);
                    let w = if kind == K_WIDE { 2 } else { 1 };
                    cells += count * w;
                    if cells > room {
                        return Err(());
                    }
                    if kind == K_LEAD {
                        leads += count;
                    }
                    shape_scratch.push_units(kind, count);
                }
            }
            let reflow = cells - leads;
            let tail_empty = r.at_most(reflow).ok_or(())?;
            let extra_rows = r.at_most(1).ok_or(())?;
            total_cells += cells as usize;
            shape_scratch.finish_single_record(tail_empty, extra_rows);
            let st = if block_written {
                super::rewrap::written_state(shape_scratch)
            } else {
                super::rewrap::natural(shape_scratch, 0, from, false)
            };
            let next = super::rewrap::step(shape_scratch, &st, from, to);
            total_rows = total_rows.saturating_add(next.k);
            if !super::rewrap::is_natural(shape_scratch, &next, to) {
                new_states.push((rec_idx as u32, next));
            }
        } else if trivial {
            let units = r.at_most(room).ok_or(())?;
            total_cells += units as usize;
            total_rows = total_rows.saturating_add(units.div_ceil(c).max(1));
        } else {
            let entries = r.varint().ok_or(())?;
            if entries > (r.remaining() / 2) as u64 {
                return Err(());
            }
            let map_pos = r.pos;
            let mut cells = 0u64;
            let mut rows = 0u64;
            let mut col = 0u64;
            let mut saw_lead = false;
            for _ in 0..entries {
                let tag = r.byte().ok_or(())?;
                if tag & 0x80 != 0 {
                    return Err(());
                }
                let count = r.at_most(room).ok_or(())?;
                if count == 0 {
                    return Err(());
                }
                let kind = tag_kind(tag);
                match kind {
                    K_NARROW => {
                        cells += count;
                        if cells > room {
                            return Err(());
                        }
                        let tot = col + count;
                        if tot < c {
                            col = tot;
                        } else if tot == c {
                            rows += 1;
                            col = 0;
                        } else {
                            rows += tot / c;
                            col = tot % c;
                        }
                    }
                    K_WIDE => {
                        cells += count * 2;
                        if cells > room {
                            return Err(());
                        }
                        if count == 1 {
                            if col + 2 <= c {
                                col += 2;
                                if col == c {
                                    rows += 1;
                                    col = 0;
                                }
                            } else {
                                rows += 1;
                                if c == 2 {
                                    rows += 1;
                                    col = 0;
                                } else {
                                    col = 2;
                                }
                            }
                        } else {
                            let fit = (c - col) / 2;
                            if count <= fit {
                                col += count * 2;
                                if col == c {
                                    rows += 1;
                                    col = 0;
                                }
                            } else {
                                rows += 1;
                                let rem = count - fit;
                                if c_even {
                                    rows += rem / per_row;
                                    col = (rem % per_row) * 2;
                                } else {
                                    let full = (rem - 1) / per_row;
                                    rows += full;
                                    col = (rem - full * per_row) * 2;
                                }
                            }
                        }
                    }
                    K_WIDE_LONE => {
                        cells += count;
                        if cells > room {
                            return Err(());
                        }
                        if count == 1 {
                            if col + 1 < c {
                                col += 1;
                            } else {
                                rows += 1;
                                col = 1;
                            }
                        } else {
                            let take = count.min(c - 1 - col);
                            col += take;
                            let rem = count - take;
                            if rem > 0 {
                                rows += 1;
                                let full = (rem - 1) / (c - 1);
                                rows += full;
                                col = rem - full * (c - 1);
                            }
                        }
                    }
                    K_LEAD => {
                        cells += count;
                        if cells > room {
                            return Err(());
                        }
                        saw_lead = true;
                    }
                    _ => unreachable!("2-bit unit kind"),
                }
            }
            total_cells += cells as usize;
            if widening && block_written && saw_lead {
                shape_scratch.clear(block.width);
                let mut rr = Reader {
                    buf: scratch,
                    pos: map_pos,
                };
                for _ in 0..entries {
                    let tag = rr.byte().ok_or(())?;
                    let count = rr.varint().ok_or(())?;
                    shape_scratch.push_units(tag_kind(tag), count);
                }
                shape_scratch.finish_single_record(0, 0);
                let st = super::rewrap::written_state(shape_scratch);
                let next = super::rewrap::step(shape_scratch, &st, from, to);
                total_rows = total_rows.saturating_add(next.k);
                if !super::rewrap::is_natural(shape_scratch, &next, to) {
                    new_states.push((rec_idx as u32, next));
                }
            } else {
                let k = (rows + u64::from(col > 0)).max(1);
                total_rows = total_rows.saturating_add(k);
            }
        }
    }
    if !r.done() {
        return Err(());
    }
    Ok(total_rows)
}

fn parse_layout_bytes(raw: &[u8], records: usize, width: usize) -> Option<Layout> {
    // A record takes at least two bytes.
    if records > MAX_BLOCK_RECORDS || records > raw.len() / 2 {
        return None;
    }
    let mut r = Reader::new(raw);
    let mut out = Layout {
        recs: Vec::with_capacity(records),
        map: Vec::new(),
    };
    let mut total = 0usize;
    for _ in 0..records {
        let header = r.byte()?;
        if header & !H_ALL != 0 {
            return None;
        }
        let mut m = RecMeta {
            cont: header & H_CONT != 0,
            one_run: header & H_ONE_RUN != 0,
            trivial: header & H_TRIVIAL != 0,
            start: total,
            ..RecMeta::default()
        };
        let room = (MAX_BLOCK_CELLS - total) as u64;
        let start = out.map.len();
        if m.trivial {
            let units = r.at_most(room)? as u32;
            m.units = units;
            m.cells = units;
            if units > 0 {
                out.map.push((TAG_PLAIN, units));
            }
        } else {
            let entries = r.varint()?;
            if entries > (r.remaining() / 2) as u64 {
                return None;
            }
            let mut cells = 0u64;
            for _ in 0..entries {
                let tag = r.byte()?;
                if tag & 0x80 != 0 {
                    return None;
                }
                let count = r.at_most(room)?;
                if count == 0 {
                    return None;
                }
                let width = if tag_kind(tag) == K_WIDE { 2 } else { 1 };
                cells += count * width;
                if cells > room {
                    return None;
                }
                m.units += count as u32;
                if tag_kind(tag) == K_LEAD {
                    m.leads += count as u32;
                }
                out.map.push((tag, count as u32));
            }
            m.cells = cells as u32;
        }
        m.map = start..out.map.len();
        if header & H_TAIL != 0 {
            m.tail_empty = r.at_most(u64::from(m.reflow()))? as u32;
            // Only a line's last row can be blank past its stored cells.
            m.extra_rows = r.at_most(1)? as u32;
        }
        if m.cont && (m.extra_rows != 0 || m.cells as usize % width != 0) {
            return None;
        }
        total += m.cells as usize;
        out.recs.push(m);
    }
    r.done().then_some(out)
}

/// A decoded block: every record's written cells, in order.
#[derive(Clone, Debug, Default)]
pub struct Decoded {
    pub layout: Layout,
    pub cells: Vec<Cell>,
}

impl Decoded {
    /// Record `i`'s written cells (its rows' cells, without the trailing
    /// default cells of a line's last row and without implied wraps).
    pub fn record(&self, i: usize) -> &[Cell] {
        match self.layout.recs.get(i) {
            Some(m) => self
                .cells
                .get(m.start..m.start + m.cells as usize)
                .unwrap_or(&[]),
            None => &[],
        }
    }

    /// Retained heap bytes held by this decoded block (`Arc<Decoded>` header,
    /// cell and layout buffers, and unique `Arc<CellExtra>` allocations with
    /// their combining-mark buffers, counting shared extras once).
    pub fn retained_bytes(&self) -> usize {
        let mut bytes = 2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<Self>()
            + self.cells.capacity() * std::mem::size_of::<Cell>()
            + self.layout.recs.capacity() * std::mem::size_of::<RecMeta>()
            + self.layout.map.capacity() * std::mem::size_of::<(u8, u32)>();
        let mut last_shared: usize = 0;
        let mut seen: Option<HashSet<usize>> = None;
        for cell in &self.cells {
            let Some(extra) = cell.extra.as_ref() else {
                continue;
            };
            if Arc::strong_count(extra) == 1 {
                bytes += extra.arc_heap_bytes();
                continue;
            }
            let ptr = Arc::as_ptr(extra) as usize;
            if ptr == last_shared {
                continue;
            }
            last_shared = ptr;
            let set = seen.get_or_insert_with(HashSet::new);
            if set.insert(ptr) {
                bytes += extra.arc_heap_bytes();
            }
        }
        bytes
    }
}

/// Decompress the text frame into `out`. Fails closed.
pub fn text_frame(block: &Block, out: &mut Vec<u8>) -> Option<()> {
    block.text.unpack_into(out)
}

/// Decode every record of `block`. Fails closed on anything it did not
/// write, and never panics.
pub fn decode_block(block: &Block) -> Option<Decoded> {
    decode_cells(block, &|i| block.links.get(i).cloned().map(Some))
}

/// [`decode_block`] with the link table kept outside the block
/// ([`Block::take_links`]). A `None` entry is a link no live record uses
/// any more: cells of dead records that held it decode without a link.
pub fn decode_block_with(block: &Block, links: &[Option<Hyperlink>]) -> Option<Decoded> {
    decode_cells(block, &|i| links.get(i).cloned())
}

/// Decode `block`, looking its links up with `link` (`None`: no such index;
/// `Some(None)`: a dropped link).
fn decode_cells(
    block: &Block,
    link: &dyn Fn(usize) -> Option<Option<Hyperlink>>,
) -> Option<Decoded> {
    let mut scratch = Vec::new();
    let layout = parse_layout(block, &mut scratch)?;
    let mut text = scratch;
    block.text.unpack_into(&mut text)?;
    let text = std::str::from_utf8(&text).ok()?;
    let mut attr_raw = Vec::new();
    block.attrs.unpack_into(&mut attr_raw)?;
    let mut ar = Reader::new(&attr_raw);

    // The table: each entry takes at least five bytes, and belongs to at
    // least one written cell, so a block the builder made never has more
    // entries than a block holds cells (`peek` includes the open record's).
    // That bounds `protos` by the cells the decoder would reserve anyway.
    let count = ar.at_most(((attr_raw.len() / 5).min(MAX_BLOCK_CELLS)) as u64)? as usize;
    let mut protos = Vec::with_capacity(count);
    for _ in 0..count {
        let key = AttrKey {
            fg: ar.u32()?,
            bg: ar.u32()?,
            flags: ar.u32()?,
            ul: ar.u32()?,
            link: ar.u32()?,
        };
        protos.push(proto_cell(&key, link)?);
    }

    let total: usize = layout.recs.iter().map(|m| m.cells as usize).sum();
    let mut cells = Vec::with_capacity(total);
    let mut chars = text.chars();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for m in &layout.recs {
        runs.clear();
        if m.one_run {
            runs.push((ar.u32()?, m.units));
        } else {
            let n = ar.at_most(u64::from(m.units))?;
            if n > (ar.remaining() / 2) as u64 {
                return None;
            }
            for _ in 0..n {
                runs.push((ar.u32()?, ar.u32()?));
            }
        }
        if runs.iter().map(|r| u64::from(r.1)).sum::<u64>() != u64::from(m.units) {
            return None;
        }
        // Fast path for records of plain ASCII narrow cells: avoids per-cell
        // UTF-8 decoding, kind dispatch, and `Cell::clone` when attributes carry
        // no extra storage.
        if m.trivial && m.units > 0 {
            let rest = chars.as_str();
            let n = m.units as usize;
            if rest.len() >= n && rest.as_bytes()[..n].is_ascii() {
                let bytes = &rest.as_bytes()[..n];
                let mut pos = 0usize;
                for &(attr, count) in &runs {
                    if count == 0 {
                        continue;
                    }
                    let proto = protos.get(attr as usize)?;
                    let chunk = &bytes[pos..pos + count as usize];
                    pos += count as usize;
                    if proto.extra.is_none() {
                        let (fg, bg, flags) = (proto.fg, proto.bg, proto.flags);
                        cells.extend(chunk.iter().map(|&b| Cell {
                            c: b as char,
                            fg,
                            bg,
                            flags,
                            extra: None,
                        }));
                    } else {
                        for &b in chunk {
                            let mut cell = proto.clone();
                            cell.c = b as char;
                            cells.push(cell);
                        }
                    }
                }
                let after = &rest[n..];
                if m.cont {
                    chars = after.chars();
                } else {
                    if after.as_bytes().first() != Some(&b'\n') {
                        return None;
                    }
                    chars = after[1..].chars();
                }
                continue;
            }
        }
        let mut run = 0;
        let mut run_left = runs.first().map_or(0, |r| r.1);
        for &(tag, count) in layout.map.get(m.map.clone())? {
            let (kind, nscalars) = (tag_kind(tag), tag_scalars(tag));
            for _ in 0..count {
                while run_left == 0 {
                    run += 1;
                    run_left = runs.get(run)?.1;
                }
                run_left -= 1;
                let mut cell = protos.get(runs.get(run)?.0 as usize)?.clone();
                if nscalars > 0 {
                    cell.c = chars.next()?;
                    for _ in 1..nscalars {
                        cell.push_zerowidth(chars.next()?);
                    }
                }
                match kind {
                    K_WIDE => {
                        if !cell.flags.contains(Flags::WIDE_CHAR) {
                            return None;
                        }
                        let spacer = implied_spacer(&cell);
                        cells.push(cell);
                        cells.push(spacer);
                    }
                    K_WIDE_LONE if !cell.flags.contains(Flags::WIDE_CHAR) => return None,
                    K_LEAD if !cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) => return None,
                    _ => cells.push(cell),
                }
            }
        }
        if !m.cont && chars.next()? != '\n' {
            return None;
        }
    }
    if chars.next().is_some() || !ar.done() || cells.len() != total {
        return None;
    }
    Some(Decoded { layout, cells })
}

fn proto_cell(k: &AttrKey, link: &dyn Fn(usize) -> Option<Option<Hyperlink>>) -> Option<Cell> {
    let mut cell = Cell {
        c: ' ',
        fg: color_from_key(k.fg)?,
        bg: color_from_key(k.bg)?,
        flags: Flags::from_bits(k.flags & !EXTRA_EMPTY)?,
        extra: None,
    };
    if k.ul != 0 {
        cell.set_underline_color(Some(color_from_key(k.ul - 1)?));
    }
    if k.link != 0 {
        cell.set_hyperlink(link(k.link as usize - 1)?);
    }
    if k.flags & EXTRA_EMPTY != 0 {
        if cell.extra.is_some() {
            return None;
        }
        cell.extra = Some(Arc::new(CellExtra::default()));
    }
    Some(cell)
}

#[cfg(test)]
mod recount_tests {
    use super::*;
    use crate::grid::Row;
    use crate::index::Column;

    #[test]
    fn recount_layout_fast_clears_states_on_truncated_layout_error() {
        let width = 8;
        let mut b = BlockBuilder::new(width);
        // First record: erased continuation row (`has_tail = true`) that
        // narrows into a non-natural state (`k != rows_nat`, 3 != 1), pushing
        // into `new_states`.
        let mut r0: Row<Cell> = Row::new(width);
        r0[Column(0)].c = 'a';
        r0[Column(1)].c = 'b';
        r0[Column(width - 1)].flags.insert(Flags::WRAPLINE);
        let r1: Row<Cell> = Row::new(width);
        b.begin_line();
        b.begin_record();
        b.push_cells(&r0[..], width, true);
        b.push_cells(&r1[..], 0, false);
        b.end_record(false, 1);

        // Second record: ordinary line whose bytes will be truncated below.
        let mut r2: Row<Cell> = Row::new(width);
        r2[Column(0)].c = 'z';
        b.begin_line();
        b.begin_record();
        b.push_cells(&r2[..], 1, false);
        b.end_record(false, 0);

        let mut block = b.seal();
        let mut raw = Vec::new();
        assert!(block.layout.unpack_into(&mut raw).is_some());
        // Truncate inside the second record so `recount_layout_fast` hits an
        // early `?` exit after pushing record 0's state into `new_states`.
        raw.pop();
        block.layout = Frame::pack(&raw, false);

        let mut scratch = Vec::new();
        let mut shape = super::super::shape::Shape::new(width as u32);
        let mut states = Vec::new();
        let res = recount_layout_fast(
            &block,
            0..2,
            width as u32,
            4,
            true,
            &mut scratch,
            &mut shape,
            &mut states,
        );
        assert!(res.is_err());
        assert!(
            states.is_empty(),
            "recount_layout_fast left partial states on error: {states:?}"
        );
    }
}
