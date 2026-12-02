//! The cold store: history rows older than the hot ring, kept as format 2
//! blocks (Kettle's compact scrollback design, sections 5.1, 5.4, 5.5, 5.7
//! and 5.8).
//!
//! Rows leave the hot ring one at a time, oldest first, into the open block
//! ([`ColdStore::push_row`]); a full block seals. Every cold row has an id:
//! the oldest live row is [`ColdStore::base`], the newest
//! [`ColdStore::end`] - 1, and a hot row that leaves the ring next takes
//! `end`. Ids only grow, except that a column change
//! ([`ColdStore::reflow`]) numbers the rows again from `base`.
//!
//! Sealed blocks are immutable and shared between clones. Beside each the
//! store keeps its live record range and rows, its links with the live
//! records that use each, and the records that end irregular lines.
//! Removing rows (eviction at the oldest end, promotion at the newest) seals
//! the open block first, so only sealed blocks shrink, and a link leaves the
//! store, giving back its OSC 8 charge, as soon as no live cell holds it.
//!
//! Every block is written at the store's width: a column change decodes
//! each line, rewraps it with the grid's own loop ([`reflow_ref`]) and
//! encodes it again. A row is therefore its record's written row, from the
//! oldest line's head trim on.
//!
//! Reads come in three kinds. The view window holds copies of the rows near
//! the viewport, refreshed by every `&mut` path that moves the view or the
//! rows under it, so per-frame readers index them like hot rows. The row
//! calls ([`ColdStore::row_end`], [`ColdStore::visit`] and the rest) answer
//! from layout records, or decode one block at a time into a reader's own
//! row. Any other indexing falls back to an append-only arena that the next
//! `&mut` access clears, and counts as a fallback read.
//!
//! Terminal output is untrusted. The store's own counts are bounded by what
//! it was given: rows by the grid's line cap, records and cells per block by
//! the codec's caps, links by the terminal's OSC 8 budget. A block that does
//! not decode reads as blank rows (and fails a debug assertion).

use std::cell::{Cell as StdCell, OnceCell, RefCell, UnsafeCell};
use std::cmp::{max, min};
use std::collections::{HashMap, VecDeque};
use std::mem;
use std::ops::{ControlFlow, Range};
use std::sync::Arc;

use super::codec::{
    self, Block, BlockBuilder, Caps, Decoded, K_LEAD, K_NARROW, K_WIDE, Layout, LineCarry, tag_kind,
};
use super::reference::reflow_ref;
use crate::grid::{Row, RowEnd};
use crate::index::Column;
use crate::term::cell::{Cell, Flags, Hyperlink};

/// Rows the view window keeps beyond the viewport on each side: the media
/// card band (13) and the reach of hint selection (16).
pub const VIEW_MARGIN: usize = 16;

/// Bytes of decoded blocks the store keeps for reuse, at most: read memory,
/// a fixed amount per pane (design section 5.8), not history memory. A
/// block bigger than this is decoded for the read and not kept.
pub const CACHE_BYTES: usize = 2 << 20;

/// Bytes of parsed layouts the store keeps for reuse, at most (but always
/// the newest), and entries.
const LAYOUT_BYTES: usize = 1 << 20;
const LAYOUT_ENTRIES: usize = 16;

/// Rows per arena chunk. A chunk never grows, so rows in it never move.
const ARENA_CHUNK: usize = 64;

// ------------------------------------------------------------------ caches

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    /// The block's id.
    id: u64,
    /// The open block's version; 0 for a sealed block.
    version: u64,
}

/// A least-recently-used cache, bounded in bytes and entries. With
/// `keep_one` it keeps the newest entry whatever its size; without, an entry
/// over the bound is not kept at all.
#[derive(Debug)]
struct Lru<V> {
    entries: VecDeque<(Key, V, usize)>,
    bytes: usize,
    max_entries: usize,
    keep_one: bool,
}

impl<V: Clone> Lru<V> {
    fn new(max_entries: usize, keep_one: bool) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            max_entries,
            keep_one,
        }
    }

    fn get(&mut self, key: Key) -> Option<V> {
        let last = self.entries.len().checked_sub(1)?;
        if self.entries[last].0 == key {
            return Some(self.entries[last].1.clone());
        }
        let i = self.entries.iter().rposition(|e| e.0 == key)?;
        let entry = self.entries.remove(i)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }

    /// Keep `value` within `max_bytes`, dropping the least recently used.
    fn insert(&mut self, key: Key, value: V, bytes: usize, max_bytes: usize) {
        if bytes > max_bytes && !self.keep_one {
            return;
        }
        self.bytes += bytes;
        self.entries.push_back((key, value, bytes));
        while self.entries.len() > 1
            && (self.bytes > max_bytes || self.entries.len() > self.max_entries)
        {
            if let Some((_, _, b)) = self.entries.pop_front() {
                self.bytes -= b;
            }
        }
    }

    /// Forget every entry of block `id`.
    fn purge(&mut self, id: u64) {
        let mut bytes = 0;
        self.entries.retain(|e| {
            let keep = e.0.id != id;
            if !keep {
                bytes += e.2;
            }
            keep
        });
        self.bytes -= bytes;
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

/// What reads need of a block's layout, about 20 bytes a record: each
/// record's rows at the block's width, whether it goes on, its stored cells,
/// its last non-empty cell, and the cell map of records that are not all
/// narrow one-scalar units.
#[derive(Debug)]
struct Parsed {
    /// `before[r]`: the rows of records `0..r`; one entry per record and one
    /// past the last.
    before: Vec<u64>,
    /// Per record: bit 31, it goes on; bit 30, its map is trivial; the rest,
    /// its first entry in `map`.
    info: Vec<u32>,
    /// Per record: stored cells.
    cells: Vec<u32>,
    /// Per record: the reflow end of its last cell that is not empty.
    nonempty: Vec<u32>,
    map: Vec<(u8, u32)>,
}

const INFO_CONT: u32 = 1 << 31;
const INFO_TRIVIAL: u32 = 1 << 30;
const INFO_MAP: u32 = INFO_TRIVIAL - 1;

impl Parsed {
    fn new(layout: Layout, width: usize) -> Self {
        let records = layout.recs.len();
        let mut parsed = Self {
            before: Vec::with_capacity(records + 1),
            info: Vec::with_capacity(records),
            cells: Vec::with_capacity(records),
            nonempty: Vec::with_capacity(records),
            map: Vec::new(),
        };
        let mut rows = 0u64;
        parsed.before.push(0);
        for rec in &layout.recs {
            rows = rows.saturating_add(rec.rows(width));
            parsed.before.push(rows);
            let mut info = (parsed.map.len() as u32) & INFO_MAP;
            if rec.cont {
                info |= INFO_CONT;
            }
            if rec.trivial {
                info |= INFO_TRIVIAL;
            } else {
                parsed
                    .map
                    .extend_from_slice(layout.map.get(rec.map.clone()).unwrap_or(&[]));
            }
            parsed.info.push(info);
            parsed.cells.push(rec.cells);
            parsed.nonempty.push(rec.nonempty());
        }
        parsed.before.shrink_to_fit();
        parsed.map.shrink_to_fit();
        parsed
    }

    /// Bytes the parsed layout takes.
    fn bytes(&self) -> usize {
        self.before.capacity() * 8
            + (self.info.capacity() + self.cells.capacity() + self.nonempty.capacity()) * 4
            + self.map.capacity() * mem::size_of::<(u8, u32)>()
    }

    fn rows(&self, rec: u32) -> u64 {
        let r = rec as usize;
        match (self.before.get(r), self.before.get(r + 1)) {
            (Some(a), Some(b)) => b - a,
            _ => 0,
        }
    }

    fn cont(&self, rec: u32) -> bool {
        self.info
            .get(rec as usize)
            .is_some_and(|i| i & INFO_CONT != 0)
    }

    /// Record `rec`'s cell-map entries; empty for a trivial map.
    fn entries(&self, rec: u32) -> &[(u8, u32)] {
        let r = rec as usize;
        let Some(&info) = self.info.get(r) else {
            return &[];
        };
        if info & INFO_TRIVIAL != 0 {
            return &[];
        }
        let start = (info & INFO_MAP) as usize;
        let end = self
            .info
            .get(r + 1)
            .map_or(self.map.len(), |&next| (next & INFO_MAP) as usize);
        self.map.get(start..end).unwrap_or(&[])
    }

    /// The unit kind of record `rec`'s stored cell `cell`: [`K_NARROW`] past
    /// the stored cells, and for the spacer half of a [`K_WIDE`] unit.
    fn kind_at(&self, rec: u32, cell: u64) -> u8 {
        let mut pos = 0u64;
        for &(tag, count) in self.entries(rec) {
            let kind = tag_kind(tag);
            let span = u64::from(count) * if kind == K_WIDE { 2 } else { 1 };
            if cell < pos + span {
                return if kind == K_WIDE && (cell - pos) % 2 == 1 {
                    K_NARROW
                } else {
                    kind
                };
            }
            pos += span;
        }
        K_NARROW
    }

    /// Record `rec`'s last stored cell is a leading spacer.
    fn ends_with_lead(&self, rec: u32) -> bool {
        let cells = self.cells.get(rec as usize).copied().unwrap_or(0);
        cells > 0 && self.kind_at(rec, u64::from(cells) - 1) == K_LEAD
    }

    /// One past the stored position of record `rec`'s last cell that is not
    /// empty, or 0: the reflow end the record keeps, mapped back through its
    /// leading spacers (which take no reflow position).
    fn nonempty_end(&self, rec: u32) -> u64 {
        let end = u64::from(self.nonempty.get(rec as usize).copied().unwrap_or(0));
        let entries = self.entries(rec);
        if end == 0 || entries.is_empty() {
            return end;
        }
        let target = end - 1;
        let (mut written, mut reflow) = (0u64, 0u64);
        for &(tag, count) in entries {
            let kind = tag_kind(tag);
            let cells = if kind == K_WIDE { 2 } else { 1 };
            let per = if kind == K_LEAD { 0 } else { cells };
            let span = u64::from(count) * per;
            if per > 0 && target < reflow + span {
                return written + (target - reflow) + 1;
            }
            written += u64::from(count) * cells;
            reflow += span;
        }
        written
    }
}

// ------------------------------------------------------------------ blocks

/// The links a record uses, each with its first and last stored cell in
/// the record: a head trim drops a link whose last cell it removes, a cut
/// one whose first.
#[derive(Clone, Debug)]
struct RecUses {
    rec: u32,
    links: Vec<(u32, u64, u64)>,
}

/// A sealed block and what the store keeps beside it.
#[derive(Clone, Debug)]
struct Entry {
    id: u64,
    block: Arc<Block>,
    /// The block's links by table index; `None` once no live record uses
    /// one.
    links: Vec<Option<Hyperlink>>,
    /// Live records using each link.
    counts: Vec<u32>,
    /// The records that use links, in order.
    uses: VecDeque<RecUses>,
    /// The records that end an irregular line, in order.
    irregular: VecDeque<u32>,
    /// Live records.
    live: Range<u32>,
    /// The id of the first live record's first row (head-trimmed rows
    /// included).
    start: u64,
    /// Rows of the live records.
    rows: u64,
    /// The partial-wrap epoch the block was written in.
    epoch: u64,
}

impl Entry {
    fn end(&self) -> u64 {
        self.start + self.rows
    }

    /// Forget record `rec`'s link uses and give back what it held; true if
    /// a link left the block.
    fn release(&mut self, rec: u32, front: bool) -> bool {
        let uses = if front {
            match self.uses.front() {
                Some(u) if u.rec == rec => self.uses.pop_front(),
                _ => None,
            }
        } else {
            match self.uses.back() {
                Some(u) if u.rec == rec => self.uses.pop_back(),
                _ => None,
            }
        };
        let mut dropped = false;
        for (link, ..) in uses.map(|u| u.links).unwrap_or_default() {
            dropped |= self.unuse(link);
        }
        dropped
    }

    /// One live record fewer uses `link`; true if that was the last.
    fn unuse(&mut self, link: u32) -> bool {
        let i = link as usize;
        let Some(count) = self.counts.get_mut(i) else {
            return false;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            if let Some(slot) = self.links.get_mut(i) {
                *slot = None;
            }
            return true;
        }
        false
    }

    /// Recheck record `rec`'s link uses against the surviving cell slice
    /// `cells[start_cell..end_cell]` once both ends of the record have been
    /// trimmed, dropping links that no longer appear and tightening surviving
    /// first/last positions. Returns how many links left the block entirely.
    fn trim_both_ends(
        &mut self,
        rec: u32,
        front: bool,
        cells: &[Cell],
        start_cell: u64,
        end_cell: u64,
    ) -> u64 {
        let matches = if front {
            self.uses.front().is_some_and(|u| u.rec == rec)
        } else {
            self.uses.back().is_some_and(|u| u.rec == rec)
        };
        if !matches {
            return 0;
        }
        let from = usize::try_from(start_cell)
            .unwrap_or(usize::MAX)
            .min(cells.len());
        let to = usize::try_from(end_cell)
            .unwrap_or(usize::MAX)
            .min(cells.len());
        let mut spans: HashMap<usize, (u64, u64)> = HashMap::new();
        for (i, cell) in cells[from..to].iter().enumerate() {
            if let Some(link) = cell.hyperlink() {
                let pos = (from + i) as u64;
                spans
                    .entry(link.allocation())
                    .and_modify(|s| s.1 = pos)
                    .or_insert((pos, pos));
            }
        }
        let mut gone = Vec::new();
        let links = &self.links;
        let u = if front {
            self.uses.front_mut().unwrap()
        } else {
            self.uses.back_mut().unwrap()
        };
        u.links.retain_mut(|l| {
            let span = links
                .get(l.0 as usize)
                .and_then(Option::as_ref)
                .and_then(|h| spans.get(&h.allocation()));
            if let Some(&(first, last)) = span {
                l.1 = first;
                l.2 = last;
                true
            } else {
                gone.push(l.0);
                false
            }
        });
        if u.links.is_empty() {
            if front {
                self.uses.pop_front();
            } else {
                self.uses.pop_back();
            }
        }
        let mut dropped = 0u64;
        for link in gone {
            dropped += u64::from(self.unuse(link));
        }
        dropped
    }

    fn is_irregular(&self, rec: u32) -> bool {
        self.irregular.binary_search(&rec).is_ok()
    }
}

/// The block being written.
#[derive(Clone)]
struct Open {
    id: u64,
    b: BlockBuilder,
    /// A record is open: its rows are in `b` but it is not closed.
    rec_open: bool,
    /// Rows of the open record.
    rec_rows: u32,
    /// Links the open record uses, with their first and last cell in it.
    rec_uses: Vec<(u32, u64, u64)>,
    /// Rows pushed into the block.
    rows: u64,
    counts: Vec<u32>,
    uses: VecDeque<RecUses>,
    irregular: VecDeque<u32>,
    start: u64,
    epoch: u64,
    /// Changes with every row, so cached reads of the block go stale.
    version: u64,
}

/// The open block's reads, with the version they were taken at.
type Peeked = (u64, Arc<OpenPeek>);

/// One open block's worth of reads: the block (closed records plus the
/// open one as a segment that goes on) and its links.
struct OpenPeek {
    block: Block,
    links: Vec<Option<Hyperlink>>,
}

// ------------------------------------------------------------ view window

/// Copies of the cold rows near the viewport.
#[derive(Clone, Debug, Default)]
struct Window {
    /// The id of `rows[0]`.
    top: u64,
    rows: VecDeque<Row<Cell>>,
    /// The ids the window should hold; may reach past the cold rows, into
    /// hot rows that will leave the ring later.
    want: Range<u64>,
}

impl Window {
    fn end(&self) -> u64 {
        self.top + self.rows.len() as u64
    }

    fn get(&self, id: u64) -> Option<&Row<Cell>> {
        id.checked_sub(self.top)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| self.rows.get(i))
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.top = 0;
    }
}

/// Rows that indexing outside the view window built: append-only, so the
/// references it hands out stay valid until the next `&mut` access clears
/// it.
#[derive(Default)]
struct Arena {
    chunks: UnsafeCell<Vec<Vec<Row<Cell>>>>,
    rows: StdCell<usize>,
    /// The id of the newest row, so that reading it again (cell by cell,
    /// as direct readers do) does not build it again.
    last: StdCell<Option<u64>>,
}

impl Arena {
    /// The newest row, if it is row `id`.
    fn last(&self, id: u64) -> Option<&Row<Cell>> {
        if self.last.get() != Some(id) {
            return None;
        }
        // SAFETY: as in `alloc`: only this thread reaches the arena while
        // `&self` lives, and rows are dropped only by `clear` (`&mut self`).
        unsafe {
            let chunks = &*self.chunks.get();
            let row: *const Row<Cell> = chunks.last()?.last()?;
            Some(&*row)
        }
    }

    fn alloc(&self, id: u64, row: Row<Cell>) -> &Row<Cell> {
        self.last.set(Some(id));
        // SAFETY: `UnsafeCell` makes the store `!Sync`, so only this thread
        // reaches the arena while `&self` lives, and nothing here can call
        // back into it. Chunks are created with their final capacity and
        // never grow, so pushing to one never moves a row an earlier call
        // handed out; reallocating the outer vector moves only the chunks'
        // headers, not their rows. Rows are dropped only by `clear`, which
        // takes `&mut self`, so no reference handed out here outlives them.
        unsafe {
            let chunks = &mut *self.chunks.get();
            if chunks
                .last()
                .is_none_or(|chunk| chunk.len() == chunk.capacity())
            {
                chunks.push(Vec::with_capacity(ARENA_CHUNK));
            }
            let chunk = chunks.last_mut().unwrap_unchecked();
            chunk.push(row);
            self.rows.set(self.rows.get() + 1);
            let row: *const Row<Cell> = chunk.last().unwrap_unchecked();
            &*row
        }
    }

    fn clear(&mut self) {
        let chunks = self.chunks.get_mut();
        if !chunks.is_empty() {
            chunks.clear();
            self.rows.set(0);
            self.last.set(None);
        }
    }
}

impl Clone for Arena {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for Arena {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Arena")
    }
}

// ------------------------------------------------------------------- store

/// Count `$value` into statistic `$field`, in test and fuzzing builds; a
/// product build evaluates `$value` and keeps nothing.
macro_rules! count {
    ($store:expr, $field:ident += $value:expr) => {{
        let value = $value;
        #[cfg(any(test, feature = "fuzzing"))]
        {
            $store.stats.$field += value;
        }
        #[cfg(not(any(test, feature = "fuzzing")))]
        let _ = value;
    }};
}

/// What a store has done, for tests and measurements (test and fuzzing
/// builds only; a product build reports zeros).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub rows_pushed: u64,
    pub blocks_sealed: u64,
    pub rows_evicted: u64,
    /// Evictions that cut into a record, leaving the rest of it.
    pub head_trims: u64,
    pub records_promoted: u64,
    /// Column changes that rewrapped cold rows.
    pub reflows: u64,
    pub irregular_lines: u64,
    /// Links that left a block once no live record used them.
    pub links_dropped: u64,
    /// Partial-wrap epochs begun with cold rows.
    pub epochs: u64,
    /// Rows the view window decoded.
    pub window_rows: u64,
    /// Rows pushed in compact form, fewer cells than the width.
    pub compact_rows: u64,
    /// Rows promoted by cutting a line.
    pub rows_cut: u64,
    /// Rows of cut lines encoded again when the line grew.
    pub regrown_rows: u64,
    /// Blocks decoded on read cache misses.
    pub blocks_decoded: u64,
}

impl Stats {
    pub fn add(&mut self, other: &Stats) {
        self.rows_pushed += other.rows_pushed;
        self.blocks_sealed += other.blocks_sealed;
        self.rows_evicted += other.rows_evicted;
        self.head_trims += other.head_trims;
        self.records_promoted += other.records_promoted;
        self.reflows += other.reflows;
        self.irregular_lines += other.irregular_lines;
        self.links_dropped += other.links_dropped;
        self.epochs += other.epochs;
        self.window_rows += other.window_rows;
        self.compact_rows += other.compact_rows;
        self.rows_cut += other.rows_cut;
        self.regrown_rows += other.regrown_rows;
        self.blocks_decoded += other.blocks_decoded;
    }
}

/// What a reflow did to the rows below the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reflowed {
    /// The change to the display offset from rows below the view.
    pub offset: i64,
}

/// The cold rows of a grid of [`Cell`]s. See the module documentation.
pub struct ColdStore {
    caps: Caps,
    /// The width every block is written at.
    width: usize,
    blocks: VecDeque<Entry>,
    open: Option<Box<Open>>,
    /// Rows of the oldest line's first live record already evicted.
    head: u64,
    /// Rows of the newest live record promoted to the hot ring: the line
    /// was cut, and goes on in the ring. Only while no block is open.
    tail: u64,
    base: u64,
    end: u64,
    /// The newest line goes on in the hot ring.
    line_open: bool,
    /// The newest line's regularity state, to resume it in a new block.
    carry: LineCarry,
    /// Partial-wrap epoch: blocks written in an earlier one read without
    /// `PARTIAL_WRAPLINE`.
    epoch: u64,
    next_id: u64,
    window: Window,
    arena: Arena,
    layouts: RefCell<Lru<Arc<Parsed>>>,
    decoded: RefCell<Lru<Arc<Decoded>>>,
    /// The open block's reads, by version.
    peek: RefCell<Option<Box<Peeked>>>,
    fallback_reads: StdCell<u64>,
    /// The blank row a fallback read gets once the arena is full.
    blank: OnceCell<Box<Row<Cell>>>,
    /// Reused scratch row for [`ColdStore::visit`], kept empty between visits
    /// so it retains no cell extras or links.
    scratch: RefCell<Option<Box<Row<Cell>>>>,
    #[cfg(any(test, feature = "fuzzing"))]
    stats: Stats,
    #[cfg(any(test, feature = "fuzzing"))]
    blocks_decoded: StdCell<u64>,
}

#[cfg(any(test, feature = "fuzzing"))]
thread_local! {
    /// Lets tests whose oracles index every row directly read cold rows
    /// past the arena's bound.
    pub(crate) static UNBOUNDED_ARENA: StdCell<bool> = const { StdCell::new(false) };
}

/// Let indexing on this thread read cold rows past the arena's bound: for
/// test oracles that index every row directly. Test and fuzzing builds only.
#[cfg(any(test, feature = "fuzzing"))]
pub fn unbounded_cold_reads(on: bool) {
    UNBOUNDED_ARENA.with(|u| u.set(on));
}

impl Clone for ColdStore {
    fn clone(&self) -> Self {
        Self {
            caps: self.caps,
            width: self.width,
            blocks: self.blocks.clone(),
            open: self.open.clone(),
            head: self.head,
            tail: self.tail,
            base: self.base,
            end: self.end,
            line_open: self.line_open,
            carry: self.carry,
            epoch: self.epoch,
            next_id: self.next_id,
            window: self.window.clone(),
            arena: Arena::default(),
            layouts: RefCell::new(Lru::new(LAYOUT_ENTRIES, true)),
            decoded: RefCell::new(Lru::new(usize::MAX, false)),
            peek: RefCell::new(None),
            fallback_reads: StdCell::new(0),
            blank: OnceCell::new(),
            scratch: RefCell::new(None),
            #[cfg(any(test, feature = "fuzzing"))]
            stats: self.stats,
            #[cfg(any(test, feature = "fuzzing"))]
            blocks_decoded: StdCell::new(self.blocks_decoded.get()),
        }
    }
}

impl std::fmt::Debug for ColdStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColdStore")
            .field("width", &self.width)
            .field("blocks", &self.blocks.len())
            .field("base", &self.base)
            .field("end", &self.end)
            .field("head", &self.head)
            .field("tail", &self.tail)
            .field("line_open", &self.line_open)
            .finish_non_exhaustive()
    }
}

/// Where a cold row is.
#[derive(Clone, Copy, Debug)]
struct At {
    /// Index into the sealed blocks, or their count for the open block.
    block: usize,
    rec: u32,
    /// The row within the record.
    row: u64,
}

impl ColdStore {
    /// An empty store for rows of `width` cells.
    pub fn new(width: usize, caps: Caps) -> Self {
        Self {
            caps,
            width: width.clamp(1, codec::MAX_WIDTH),
            blocks: VecDeque::new(),
            open: None,
            head: 0,
            tail: 0,
            base: 0,
            end: 0,
            line_open: false,
            carry: LineCarry::default(),
            epoch: 0,
            next_id: 0,
            window: Window::default(),
            arena: Arena::default(),
            layouts: RefCell::new(Lru::new(LAYOUT_ENTRIES, true)),
            decoded: RefCell::new(Lru::new(usize::MAX, false)),
            peek: RefCell::new(None),
            fallback_reads: StdCell::new(0),
            blank: OnceCell::new(),
            scratch: RefCell::new(None),
            #[cfg(any(test, feature = "fuzzing"))]
            stats: Stats::default(),
            #[cfg(any(test, feature = "fuzzing"))]
            blocks_decoded: StdCell::new(0),
        }
    }

    /// What the store has done.
    pub fn stats(&self) -> Stats {
        #[cfg(any(test, feature = "fuzzing"))]
        return Stats {
            blocks_decoded: self.blocks_decoded.get(),
            ..self.stats
        };
        #[cfg(not(any(test, feature = "fuzzing")))]
        Stats::default()
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// The id of the oldest cold row.
    pub fn base(&self) -> u64 {
        self.base
    }

    /// One past the id of the newest cold row; the id the next row pushed
    /// takes.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Cold rows.
    pub fn rows(&self) -> u64 {
        self.end - self.base
    }

    pub fn is_empty(&self) -> bool {
        self.end == self.base
    }

    /// The newest cold line goes on in the hot ring.
    pub fn line_open(&self) -> bool {
        self.line_open && !self.is_empty()
    }

    /// Reads that fell back to the arena, since the store was made.
    pub fn fallback_reads(&self) -> u64 {
        self.fallback_reads.get()
    }

    /// Bytes a product build's store takes before any content: itself and
    /// its open block, whose buffers then grow with what they hold. (Test
    /// and fuzzing builds also keep statistics.)
    pub fn fixed_bytes() -> usize {
        let stats = if cfg!(any(test, feature = "fuzzing")) {
            mem::size_of::<Stats>() + mem::size_of::<StdCell<u64>>()
        } else {
            0
        };
        mem::size_of::<ColdStore>() + mem::size_of::<Open>() - stats
    }

    /// Bytes the decoded-block cache holds.
    pub fn cached_bytes(&self) -> usize {
        self.decoded.borrow().bytes
    }

    /// Rows the view window holds.
    pub fn window_rows(&self) -> usize {
        self.window.rows.len()
    }

    /// Sealed blocks, for tests and measurements.
    pub fn sealed_blocks(&self) -> usize {
        self.blocks.len()
    }

    /// Bytes the store holds for its rows: compressed frames, link strings
    /// and index entries (not the view window or caches).
    pub fn stored_bytes(&self) -> usize {
        let mut bytes = 0;
        for e in &self.blocks {
            bytes += mem::size_of::<Entry>() + mem::size_of::<Block>() + e.block.frame_bytes();
            bytes += e.links.len() * mem::size_of::<Option<Hyperlink>>() + e.counts.len() * 4;
            for link in e.links.iter().flatten() {
                bytes += link.id().len() + link.uri().len();
            }
        }
        if let Some(open) = &self.open {
            bytes += open.b.text_len() + open.b.attr_len();
        }
        bytes
    }

    // ------------------------------------------------------------ writing

    fn open_block(&mut self) -> &mut Open {
        if self.open.is_none() {
            let mut b = BlockBuilder::new(self.width);
            if self.line_open {
                b.resume_line(self.carry);
            }
            self.open = Some(Box::new(Open {
                id: self.next_id,
                b,
                rec_open: false,
                rec_rows: 0,
                rec_uses: Vec::new(),
                rows: 0,
                counts: Vec::new(),
                uses: VecDeque::new(),
                irregular: VecDeque::new(),
                start: self.end,
                epoch: self.epoch,
                version: 0,
            }));
            self.next_id += 1;
        }
        self.open.as_mut().unwrap()
    }

    /// Append the row leaving the hot ring: `cells` at the store's width,
    /// or the cells a compact row stores (every later one is default), and
    /// `occ` as [`Row`] keeps it. Its last cell's `WRAPLINE` says whether
    /// its line goes on; a row that wraps is never compact.
    pub fn push_row(&mut self, cells: &[Cell], occ: usize) {
        if self.tail > 0 {
            self.regrow();
        }
        let width = self.width;
        debug_assert!(cells.len() <= width, "a row of another width");
        let wraps = cells
            .get(width - 1)
            .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
        let caps = self.caps;
        let line_open = self.line_open;
        let id = self.end;
        let open = self.open_block();
        if !open.rec_open {
            if !line_open {
                open.b.begin_line();
            }
            open.b.begin_record();
            open.rec_open = true;
            open.rec_rows = 0;
            open.rec_uses.clear();
        }
        open.b.push_cells(cells, occ, wraps);
        if open.b.row_linked() {
            let base = u64::from(open.rec_rows) * width as u64;
            for (i, cell) in cells.iter().enumerate() {
                let Some(index) = cell
                    .link_allocation()
                    .and_then(|alloc| open.b.link_index(alloc))
                else {
                    continue;
                };
                let last = base + i as u64;
                match open.rec_uses.iter_mut().find(|u| u.0 == index) {
                    Some(u) => u.2 = last,
                    None => open.rec_uses.push((index, last, last)),
                }
            }
        }
        open.rec_rows += 1;
        open.rows += 1;
        open.version += 1;
        self.end += 1;
        count!(self, rows_pushed += 1);
        count!(self, compact_rows += u64::from(cells.len() < width));
        self.line_open = wraps;
        let open = self.open.as_mut().unwrap();
        if !wraps || open.b.cut(&caps) {
            Self::close_record(open, wraps);
            if !wraps && open.b.irregular() {
                count!(self, irregular_lines += 1);
            }
            if open.b.full(&caps) {
                self.seal();
            }
        }
        self.offer(id, cells);
    }

    /// Close the open record of `open`; `cont`: its line goes on.
    fn close_record(open: &mut Open, cont: bool) {
        let width = open.b.width() as u32;
        let extra = if cont {
            0
        } else {
            open.rec_rows
                .saturating_sub((open.b.rec_cells() as u32).div_ceil(width).max(1))
        };
        open.b.end_record(cont, extra);
        let rec = (open.b.records() - 1) as u32;
        debug_assert_eq!(
            {
                let mut a: Vec<u32> = open.rec_uses.iter().map(|u| u.0).collect();
                a.sort_unstable();
                a
            },
            {
                let mut b = open.b.record_links().to_vec();
                b.sort_unstable();
                b
            },
            "the links a record uses"
        );
        if !open.rec_uses.is_empty() {
            open.counts.resize(open.b.links().len(), 0);
            for &(link, ..) in &open.rec_uses {
                open.counts[link as usize] += 1;
            }
            open.uses.push_back(RecUses {
                rec,
                links: mem::take(&mut open.rec_uses),
            });
        }
        if !cont && open.b.irregular() {
            open.irregular.push_back(rec);
        }
        open.rec_open = false;
        open.rec_rows = 0;
    }

    /// Seal the open block, if it holds rows. A record still open is closed
    /// as a segment that goes on.
    pub fn seal(&mut self) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        if open.rec_open {
            Self::close_record(&mut open, true);
        }
        self.peek.get_mut().take();
        self.layouts.get_mut().purge(open.id);
        self.decoded.get_mut().purge(open.id);
        if open.b.is_empty() {
            return;
        }
        if self.line_open {
            self.carry = open.b.line_carry();
        }
        let records = open.b.records() as u32;
        count!(self, blocks_sealed += 1);
        let mut block = open.b.seal();
        let links: Vec<Option<Hyperlink>> = block.take_links().into_iter().map(Some).collect();
        let mut counts = open.counts;
        counts.resize(links.len(), 0);
        self.blocks.push_back(Entry {
            id: open.id,
            block: Arc::new(block),
            links,
            counts,
            uses: open.uses,
            irregular: open.irregular,
            live: 0..records,
            start: open.start,
            rows: open.rows,
            epoch: open.epoch,
        });
    }

    // ------------------------------------------------------------ reading

    fn parsed_entry(&self, e: &Entry) -> Option<Arc<Parsed>> {
        let key = Key {
            id: e.id,
            version: 0,
        };
        if let Some(p) = self.layouts.borrow_mut().get(key) {
            return Some(p);
        }
        let mut scratch = Vec::new();
        let layout = codec::parse_layout(&e.block, &mut scratch);
        debug_assert!(layout.is_some(), "a cold block's layout does not parse");
        let parsed = Arc::new(Parsed::new(layout?, e.block.width()));
        self.layouts
            .borrow_mut()
            .insert(key, parsed.clone(), parsed.bytes(), self.layout_budget());
        Some(parsed)
    }

    fn parsed_open(&self, open: &Open) -> Option<Arc<Parsed>> {
        let key = Key {
            id: open.id,
            version: open.version,
        };
        if let Some(p) = self.layouts.borrow_mut().get(key) {
            return Some(p);
        }
        let layout = open.b.peek_layout();
        debug_assert!(layout.is_some(), "the open block's layout does not parse");
        let parsed = Arc::new(Parsed::new(layout?, open.b.width()));
        let budget = self.layout_budget();
        let mut layouts = self.layouts.borrow_mut();
        layouts.purge(open.id);
        layouts.insert(key, parsed.clone(), parsed.bytes(), budget);
        Some(parsed)
    }

    fn parsed(&self, block: usize) -> Option<Arc<Parsed>> {
        match self.blocks.get(block) {
            Some(e) => self.parsed_entry(e),
            None => self.parsed_open(self.open.as_ref()?),
        }
    }

    /// Bytes the parsed-layout cache may hold.
    fn layout_budget(&self) -> usize {
        LAYOUT_BYTES
    }

    /// Bytes the decoded-block cache may hold.
    fn decoded_budget(&self) -> usize {
        CACHE_BYTES
    }

    /// Block `block` decoded, from the cache or kept there (`keep`) if it
    /// fits its budget. Bulk readers do not keep what they decode.
    fn decoded(&self, block: usize) -> Option<Arc<Decoded>> {
        self.decoded_keep(block, true)
    }

    fn decoded_keep(&self, block: usize, keep: bool) -> Option<Arc<Decoded>> {
        let entry = self.blocks.get(block);
        let open = match entry {
            Some(_) => None,
            None => Some(self.open.as_ref()?),
        };
        let key = match (entry, open) {
            (Some(e), _) => Key {
                id: e.id,
                version: 0,
            },
            (None, Some(o)) => Key {
                id: o.id,
                version: o.version,
            },
            (None, None) => return None,
        };
        if let Some(d) = self.decoded.borrow_mut().get(key) {
            return Some(d);
        }
        #[cfg(any(test, feature = "fuzzing"))]
        self.blocks_decoded.set(self.blocks_decoded.get() + 1);
        let decoded = match (entry, open) {
            (Some(e), _) => codec::decode_block_with(&e.block, &e.links),
            (None, Some(o)) => {
                let peek = self.peek_open(o);
                codec::decode_block_with(&peek.block, &peek.links)
            }
            (None, None) => None,
        };
        debug_assert!(decoded.is_some(), "a cold block does not decode");
        let decoded = Arc::new(decoded?);
        if keep {
            let bytes = decoded.retained_bytes();
            let budget = self.decoded_budget();
            let mut cache = self.decoded.borrow_mut();
            if key.version != 0 {
                cache.purge(key.id);
            }
            cache.insert(key, decoded.clone(), bytes, budget);
        }
        Some(decoded)
    }

    fn peek_open(&self, open: &Open) -> Arc<OpenPeek> {
        if let Some(cached) = &*self.peek.borrow()
            && cached.0 == open.version
        {
            return cached.1.clone();
        }
        let peek = Arc::new(OpenPeek {
            block: open.b.peek_all(),
            links: open.b.links().iter().cloned().map(Some).collect(),
        });
        *self.peek.borrow_mut() = Some(Box::new((open.version, peek.clone())));
        peek
    }

    /// The sealed blocks' end, where the open block starts.
    fn sealed_end(&self) -> u64 {
        self.blocks.back().map_or(self.base, Entry::end)
    }

    /// The block holding `id` and its first live record's first row id and
    /// live records.
    fn block_of(&self, id: u64) -> Option<(usize, u64, Range<u32>)> {
        if id < self.base || id >= self.end {
            return None;
        }
        if id >= self.sealed_end() {
            let open = self.open.as_ref()?;
            let records = open.b.records() as u32;
            return Some((self.blocks.len(), open.start, 0..records));
        }
        let i = self.blocks.partition_point(|e| e.end() <= id);
        let e = self.blocks.get(i)?;
        Some((i, e.start, e.live.clone()))
    }

    fn locate(&self, id: u64) -> Option<(At, Arc<Parsed>)> {
        let (block, start, live) = self.block_of(id)?;
        let parsed = self.parsed(block)?;
        let first = *parsed.before.get(live.start as usize)?;
        let off = id - start + first;
        let upto = parsed.before.get(..=live.end as usize)?;
        let rec = upto.partition_point(|&b| b <= off).checked_sub(1)?;
        let row = off - parsed.before[rec];
        if rec >= live.end as usize || row >= parsed.rows(rec as u32) {
            debug_assert!(false, "a cold row outside its block");
            return None;
        }
        Some((
            At {
                block,
                rec: rec as u32,
                row,
            },
            parsed,
        ))
    }

    fn block_epoch(&self, block: usize) -> u64 {
        match self.blocks.get(block) {
            Some(e) => e.epoch,
            None => self.open.as_ref().map_or(self.epoch, |o| o.epoch),
        }
    }

    fn is_irregular(&self, block: usize, rec: u32) -> bool {
        match self.blocks.get(block) {
            Some(e) => e.is_irregular(rec),
            None => self
                .open
                .as_ref()
                .is_some_and(|o| o.irregular.binary_search(&rec).is_ok()),
        }
    }

    /// Row `at` rebuilt into `out` (a row of the store's width).
    fn fill_row(&self, at: At, parsed: &Parsed, decoded: Option<&Decoded>, out: &mut Row<Cell>) {
        let width = self.width;
        let last = !parsed.cont(at.rec) && at.row + 1 == parsed.rows(at.rec);
        let strip = self.block_epoch(at.block) < self.epoch;
        let cells = decoded.map_or(&[][..], |d| d.record(at.rec as usize));
        let from = usize::try_from(at.row.saturating_mul(width as u64))
            .unwrap_or(usize::MAX)
            .min(cells.len());
        let to = from.saturating_add(width).min(cells.len());
        out.refill(|row| {
            row.extend_from_slice(&cells[from..to]);
            row.resize_with(width, Cell::default);
            if strip {
                for cell in row.iter_mut() {
                    cell.flags.remove(Flags::PARTIAL_WRAPLINE);
                }
            }
            if !last {
                row[width - 1].flags.insert(Flags::WRAPLINE);
            }
        });
    }

    /// Cold row `id`, rebuilt (blank if it is not a cold row).
    pub fn row(&self, id: u64) -> Row<Cell> {
        let mut out = Row::new(self.width);
        if let Some(row) = self.window.get(id) {
            out.clone_from(row);
            return out;
        }
        if let Some((at, parsed)) = self.locate(id) {
            let decoded = self.decoded(at.block);
            self.fill_row(at, &parsed, decoded.as_deref(), &mut out);
        }
        out
    }

    /// Cold row `id` for `Index<Line>`: from the view window, or else built
    /// into the arena, which counts as a fallback read. The arena holds at
    /// most `cap` rows until the next change; a read past that gets a blank
    /// row (and fails a debug assertion).
    pub fn index_row(&self, id: u64, cap: usize) -> &Row<Cell> {
        if let Some(row) = self.window.get(id) {
            return row;
        }
        self.fallback_reads.set(self.fallback_reads.get() + 1);
        if let Some(row) = self.arena.last(id) {
            return row;
        }
        #[cfg(any(test, feature = "fuzzing"))]
        let cap = if UNBOUNDED_ARENA.with(StdCell::get) {
            usize::MAX
        } else {
            cap
        };
        if self.arena.rows.get() >= cap {
            debug_assert!(false, "more than {cap} cold rows read outside the view");
            return self.blank.get_or_init(|| Box::new(Row::new(self.width)));
        }
        self.arena.alloc(id, self.row(id))
    }

    /// Drop the rows that indexing built; every `&mut` access does this.
    #[inline]
    pub fn clear_arena(&mut self) {
        self.arena.clear();
    }

    /// How cold row `id` ends, from its layout record; only the last row of
    /// an irregular line is decoded.
    pub fn row_end(&self, id: u64) -> RowEnd {
        let Some((at, parsed)) = self.locate(id) else {
            return RowEnd::default();
        };
        let width = self.width as u64;
        let last = !parsed.cont(at.rec) && at.row + 1 == parsed.rows(at.rec);
        if !last {
            let cell = (at.row + 1) * width - 1;
            return RowEnd {
                wraps: true,
                leading_spacer: parsed.kind_at(at.rec, cell) == K_LEAD,
            };
        }
        if !self.is_irregular(at.block, at.rec) {
            // A regular line's last row holds no leading spacer.
            return RowEnd::default();
        }
        let row = self.row(id);
        let flags = row[Column(self.width - 1)].flags;
        RowEnd {
            wraps: flags.contains(Flags::WRAPLINE),
            leading_spacer: flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
        }
    }

    /// The written end of cold row `id` ([`Row::occupied`]). A row that
    /// wraps ends with `WRAPLINE`, which is content.
    pub fn row_occupied(&self, id: u64) -> Column {
        let Some((at, parsed)) = self.locate(id) else {
            return Column(0);
        };
        if parsed.cont(at.rec) || at.row + 1 != parsed.rows(at.rec) {
            return Column(self.width);
        }
        // A line's last row is its record's last: its written end is the
        // record's last non-empty cell, if that cell is in it.
        let width = self.width as u64;
        let end = parsed.nonempty_end(at.rec);
        Column(end.saturating_sub(at.row * width).min(width) as usize)
    }

    /// Whether every cell of cold row `id` is empty ([`Row::is_clear`]).
    pub fn row_is_clear(&self, id: u64) -> bool {
        self.row_occupied(id) == Column(0)
    }

    /// Call `f` with each cold row of `ids` in order (from the newest when
    /// `rev`), one block decoded at a time into one reused row, until it
    /// breaks.
    pub fn visit<B>(
        &self,
        ids: Range<u64>,
        rev: bool,
        f: impl FnMut(u64, &Row<Cell>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.visit_keep(ids, rev, false, f)
    }

    /// [`ColdStore::visit`], keeping what it decodes in the cache when `keep`
    /// (the view window) or when the visit reads only part of a block (such as
    /// line-by-line scans), while full-block sweeps leave the cache unchanged.
    fn visit_keep<B>(
        &self,
        ids: Range<u64>,
        rev: bool,
        keep: bool,
        mut f: impl FnMut(u64, &Row<Cell>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let ids = max(ids.start, self.base)..min(ids.end, self.end);
        if ids.is_empty() {
            return ControlFlow::Continue(());
        }
        struct ScratchGuard<'a> {
            slot: &'a RefCell<Option<Box<Row<Cell>>>>,
            row: Option<Box<Row<Cell>>>,
        }
        impl Drop for ScratchGuard<'_> {
            fn drop(&mut self) {
                if let Some(mut row) = self.row.take() {
                    row.clear_cells();
                    if let Ok(mut slot) = self.slot.try_borrow_mut() {
                        *slot = Some(row);
                    }
                }
            }
        }
        let mut scratch = ScratchGuard {
            slot: &self.scratch,
            row: None,
        };
        let mut next = if rev { ids.end } else { ids.start };
        while ids.contains(&if rev { next.wrapping_sub(1) } else { next }) {
            let id = if rev { next - 1 } else { next };
            let Some((block, start, live)) = self.block_of(id) else {
                break;
            };
            let parsed = self.parsed(block);
            // The block's live rows, as ids.
            let (first, stop) = match &parsed {
                Some(p) => {
                    let first_row = p.before[live.start as usize];
                    let block_end = start + p.before[live.end as usize] - first_row;
                    (max(start, self.base), min(block_end, self.end))
                }
                None => (id, id + 1),
            };
            let span = if rev {
                max(first, ids.start)..id + 1
            } else {
                id..min(stop, ids.end)
            };
            let in_window = !self.window.rows.is_empty()
                && span.start >= self.window.top
                && span.end <= self.window.end();
            if in_window {
                if rev {
                    for row_id in span.clone().rev() {
                        if let Some(row) = self.window.get(row_id) {
                            f(row_id, row)?;
                        }
                    }
                    next = span.start;
                } else {
                    for row_id in span.clone() {
                        if let Some(row) = self.window.get(row_id) {
                            f(row_id, row)?;
                        }
                    }
                    next = span.end;
                }
                continue;
            }
            let scratch: &mut Row<Cell> = scratch.row.get_or_insert_with(|| {
                self.scratch
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut slot| slot.take())
                    .unwrap_or_else(|| Box::new(Row::from_vec(Vec::with_capacity(self.width), 0)))
            });
            let Some(p) = parsed else {
                // Fail closed: blank rows.
                for row_id in span.clone() {
                    scratch.refill(|row| row.resize_with(self.width, Cell::default));
                    f(row_id, scratch)?;
                }
                next = if rev { span.start } else { span.end };
                continue;
            };
            let partial = span.start > first || span.end < stop;
            let decoded = self.decoded_keep(block, keep || partial);
            let first_row = p.before[live.start as usize];
            let mut walk = |row_id: u64, scratch: &mut Row<Cell>| -> ControlFlow<B> {
                if let Some(row) = self.window.get(row_id) {
                    return f(row_id, row);
                }
                let off = row_id - start + first_row;
                let rec = p.before.partition_point(|&b| b <= off) - 1;
                let at = At {
                    block,
                    rec: rec as u32,
                    row: off - p.before[rec],
                };
                self.fill_row(at, &p, decoded.as_deref(), scratch);
                f(row_id, scratch)
            };
            if rev {
                for row_id in span.clone().rev() {
                    walk(row_id, scratch)?;
                }
                next = span.start;
            } else {
                for row_id in span.clone() {
                    walk(row_id, scratch)?;
                }
                next = span.end;
            }
        }
        ControlFlow::Continue(())
    }

    // ---------------------------------------------------------- the window

    /// The window's copy of cold row `id`, if it holds one.
    #[inline]
    pub fn window_row(&self, id: u64) -> Option<&Row<Cell>> {
        self.window.get(id)
    }

    /// Hold copies of the cold rows of `want` in the view window (ids past
    /// the cold rows are kept as wanted, for rows that leave the hot ring
    /// later), dropping every other.
    pub fn set_view(&mut self, want: Range<u64>) {
        let before = self.window.rows.len() as u64;
        self.fill_view(want);
        let after = self.window.rows.len() as u64;
        count!(self, window_rows += after.saturating_sub(before));
    }

    fn fill_view(&mut self, want: Range<u64>) {
        self.window.want = want.clone();
        let lo = max(want.start, self.base);
        let hi = min(want.end, self.end);
        if lo >= hi {
            self.window.clear();
            return;
        }
        let w = &mut self.window;
        if w.rows.is_empty() || w.end() <= lo || w.top >= hi {
            w.clear();
            w.top = lo;
        }
        while w.top < lo {
            w.rows.pop_front();
            w.top += 1;
        }
        while w.end() > hi {
            w.rows.pop_back();
        }
        let (top, end) = (self.window.top, self.window.end());
        if self.window.rows.is_empty() {
            self.window.top = lo;
            let mut rows = VecDeque::with_capacity((hi - lo) as usize);
            let _ = self.visit_keep(lo..hi, false, true, |_, row| {
                rows.push_back(row.clone());
                ControlFlow::<()>::Continue(())
            });
            self.window.rows = rows;
            return;
        }
        if lo < top {
            let mut rows = Vec::with_capacity((top - lo) as usize);
            let _ = self.visit_keep(lo..top, false, true, |_, row| {
                rows.push(row.clone());
                ControlFlow::<()>::Continue(())
            });
            for row in rows.into_iter().rev() {
                self.window.rows.push_front(row);
            }
            self.window.top = lo;
        }
        if end < hi {
            let mut rows = Vec::with_capacity((hi - end) as usize);
            let _ = self.visit_keep(end..hi, false, true, |_, row| {
                rows.push(row.clone());
                ControlFlow::<()>::Continue(())
            });
            self.window.rows.extend(rows);
        }
    }

    /// A row just pushed as `id`: the window copies it if it wants it.
    fn offer(&mut self, id: u64, cells: &[Cell]) {
        let w = &mut self.window;
        if !w.want.contains(&id) {
            return;
        }
        if w.rows.is_empty() {
            w.top = id;
        } else if w.end() != id {
            return;
        }
        let width = self.width;
        let mut row = Row::new(width);
        row.refill(|r| {
            r.extend_from_slice(cells);
            r.resize_with(width, Cell::default);
        });
        w.rows.push_back(row);
    }

    /// Strip `PARTIAL_WRAPLINE` from every cold row: blocks written before
    /// now read without it.
    pub fn clear_partial_wraps(&mut self) {
        if self.is_empty() {
            return;
        }
        self.seal();
        self.epoch += 1;
        count!(self, epochs += 1);
        for row in &mut self.window.rows {
            for cell in row {
                cell.flags.remove(Flags::PARTIAL_WRAPLINE);
            }
        }
    }

    // ------------------------------------------------------------ removing

    /// Drop every cold row.
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.open = None;
        self.head = 0;
        self.tail = 0;
        self.base = self.end;
        self.line_open = false;
        self.carry = LineCarry::default();
        self.window.clear();
        self.arena.clear();
        self.layouts.get_mut().clear();
        self.decoded.get_mut().clear();
        self.peek.get_mut().take();
        self.scratch.get_mut().take();
    }

    /// Evict the oldest `rows` cold rows (all of them at most); returns how
    /// many went.
    pub fn evict_front(&mut self, rows: u64) -> u64 {
        let total = min(rows, self.rows());
        let mut n = total;
        if n == 0 {
            return 0;
        }
        count!(self, rows_evicted += total);
        let width = self.width as u64;
        while n > 0 {
            if self.blocks.is_empty() {
                self.seal();
            }
            let Some(e) = self.blocks.front() else {
                debug_assert!(false, "cold rows with no block");
                self.base = self.end;
                break;
            };
            let Some(parsed) = self.parsed_entry(e) else {
                // Fail closed: drop the block whole.
                let e = self.blocks.pop_front().unwrap();
                let left = e.end() - self.base;
                self.base = e.end();
                self.head = 0;
                n = n.saturating_sub(left);
                self.forget(e.id);
                continue;
            };
            let newest = self.blocks.len() == 1 && self.open.is_none();
            let rec = self.blocks[0].live.start;
            let tail_cut = if newest && rec + 1 == self.blocks[0].live.end {
                self.tail
            } else {
                0
            };
            let rec_rows = parsed.rows(rec) - tail_cut;
            let left = rec_rows - self.head;
            if n >= left {
                let e = self.blocks.front_mut().unwrap();
                self.tail -= tail_cut;
                e.live.start += 1;
                e.start += rec_rows;
                e.rows -= rec_rows;
                let dropped = e.release(rec, true);
                count!(self, links_dropped += u64::from(dropped));
                while e.irregular.front().is_some_and(|&r| r <= rec) {
                    e.irregular.pop_front();
                }
                self.head = 0;
                self.base += left;
                n -= left;
                let id = e.id;
                if e.live.is_empty() {
                    self.blocks.pop_front();
                    self.forget(id);
                } else if dropped {
                    self.decoded.get_mut().purge(id);
                }
            } else {
                self.head += n;
                self.base += n;
                n = 0;
                count!(self, head_trims += 1);
                // Links whose last cell in the record went with the trim; if
                // the tail was already cut, recheck against surviving cells.
                let start_cell = self.head * width;
                let has_uses = self.blocks[0].uses.front().is_some_and(|u| u.rec == rec);
                let decoded = if tail_cut > 0 && has_uses {
                    self.decoded_keep(0, false)
                } else {
                    None
                };
                let e = self.blocks.front_mut().unwrap();
                let mut dropped = false;
                if let Some(decoded) = decoded.as_deref() {
                    let count = e.trim_both_ends(
                        rec,
                        true,
                        decoded.record(rec as usize),
                        start_cell,
                        rec_rows * width,
                    );
                    count!(self, links_dropped += count);
                    dropped = count > 0;
                } else if let Some(u) = e.uses.front_mut()
                    && u.rec == rec
                {
                    let gone: Vec<u32> = u
                        .links
                        .iter()
                        .filter(|l| l.2 < start_cell)
                        .map(|l| l.0)
                        .collect();
                    u.links.retain(|l| l.2 >= start_cell);
                    if u.links.is_empty() {
                        e.uses.pop_front();
                    }
                    for link in gone {
                        let gone = e.unuse(link);
                        count!(self, links_dropped += u64::from(gone));
                        dropped |= gone;
                    }
                }
                if dropped {
                    let id = e.id;
                    self.decoded.get_mut().purge(id);
                }
            }
        }
        if self.is_empty() {
            self.line_open = false;
        }
        self.trim_window();
        total
    }

    fn forget(&mut self, id: u64) {
        self.layouts.get_mut().purge(id);
        self.decoded.get_mut().purge(id);
    }

    fn trim_window(&mut self) {
        let w = &mut self.window;
        while !w.rows.is_empty() && w.top < self.base {
            w.rows.pop_front();
            w.top += 1;
        }
        while !w.rows.is_empty() && w.end() > self.end {
            w.rows.pop_back();
        }
        if w.rows.is_empty() {
            w.top = 0;
        }
    }

    /// Take the newest live record out of the store and return its rows
    /// (from the head trim on, for the oldest), oldest first: the unit of
    /// promotion. A record holds at most one segment's cells, so this is
    /// bounded. `None` when the store is empty.
    pub fn pop_back_record(&mut self) -> Option<Vec<Row<Cell>>> {
        if self.is_empty() {
            return None;
        }
        self.seal();
        let bi = self.blocks.len().checked_sub(1)?;
        let parsed = self.parsed(bi);
        let decoded = self.decoded(bi);
        let e = &self.blocks[bi];
        let rec = e.live.end - 1;
        let tail = mem::take(&mut self.tail);
        let (rec_rows, ends_line) = match &parsed {
            Some(p) => (p.rows(rec) - tail, !p.cont(rec) && tail == 0),
            None => (e.rows, true),
        };
        let skip = if bi == 0 && rec == e.live.start {
            self.head
        } else {
            0
        };
        let mut rows = Vec::with_capacity((rec_rows - skip) as usize);
        for row in skip..rec_rows {
            let mut out = Row::new(self.width);
            match &parsed {
                Some(p) => self.fill_row(
                    At {
                        block: bi,
                        rec,
                        row,
                    },
                    p,
                    decoded.as_deref(),
                    &mut out,
                ),
                None => out.refill(|r| r.resize_with(self.width, Cell::default)),
            }
            rows.push(out);
        }
        let irregular = self.is_irregular(bi, rec);
        let e = &mut self.blocks[bi];
        e.live.end -= 1;
        e.rows -= rec_rows;
        count!(self, links_dropped += u64::from(e.release(rec, false)));
        count!(self, records_promoted += 1);
        if e.irregular.back() == Some(&rec) {
            e.irregular.pop_back();
        }
        let id = e.id;
        let empty = e.live.is_empty();
        self.end -= rec_rows - skip;
        if empty {
            self.blocks.pop_back();
            if self.blocks.is_empty() {
                self.head = 0;
            }
        }
        self.forget(id);
        // The newest line now ends where the newest live record says.
        let newest = self.blocks.len().checked_sub(1);
        let carry_irregular = if ends_line {
            irregular
        } else {
            self.carry.irregular()
        };
        self.line_open = false;
        if let Some(b) = newest
            && let Some(p) = self.parsed(b)
        {
            let last = self.blocks[b].live.end - 1;
            if p.cont(last) {
                self.line_open = true;
                // Whether the line was irregular before this record is not
                // kept; assuming so only costs a rewrap.
                self.carry = LineCarry::new(carry_irregular, p.ends_with_lead(last));
            }
        }
        if self.is_empty() {
            self.base = self.end;
        }
        self.trim_window();
        Some(rows)
    }

    /// Take the newest `rows` cold rows out of the store (all of them at
    /// most) and return them, oldest first: whole records from the newest
    /// end while they fit, then the last rows of the next one. That line is
    /// cut and goes on in the hot ring; the links only its moved rows used
    /// go (design section 5.5, promoting rows).
    pub fn pop_back_rows(&mut self, rows: u64) -> Vec<Row<Cell>> {
        let mut want = min(rows, self.rows());
        let mut chunks = Vec::new();
        while want > 0 {
            self.seal();
            let Some(bi) = self.blocks.len().checked_sub(1) else {
                break;
            };
            let e = &self.blocks[bi];
            let rec = e.live.end - 1;
            let skip = if bi == 0 && rec == e.live.start {
                self.head
            } else {
                0
            };
            let Some(parsed) = self.parsed(bi) else {
                match self.pop_back_record() {
                    Some(rows) => {
                        want = want.saturating_sub(rows.len() as u64);
                        chunks.push(rows);
                        continue;
                    }
                    None => break,
                }
            };
            let live_end = parsed.rows(rec) - self.tail;
            if want >= live_end - skip {
                let Some(rows) = self.pop_back_record() else {
                    break;
                };
                want -= rows.len() as u64;
                chunks.push(rows);
                continue;
            }
            // Cut the record: its last `want` rows go.
            let from = live_end - want;
            let decoded = self.decoded_keep(bi, false);
            let mut out = Vec::with_capacity(want as usize);
            for row in from..live_end {
                let mut cells = Row::new(self.width);
                self.fill_row(
                    At {
                        block: bi,
                        rec,
                        row,
                    },
                    &parsed,
                    decoded.as_deref(),
                    &mut cells,
                );
                out.push(cells);
            }
            let irregular = if self.tail > 0 || parsed.cont(rec) {
                self.carry.irregular()
            } else {
                self.is_irregular(bi, rec)
            };
            let cut = from * self.width as u64;
            let ends_with_lead = parsed.kind_at(rec, cut - 1) == K_LEAD;
            let e = &mut self.blocks[bi];
            e.rows -= want;
            let mut dropped = false;
            if skip > 0
                && let Some(decoded) = decoded.as_deref()
            {
                let count = e.trim_both_ends(
                    rec,
                    false,
                    decoded.record(rec as usize),
                    skip * self.width as u64,
                    cut,
                );
                count!(self, links_dropped += count);
                dropped = count > 0;
            } else if let Some(u) = e.uses.back_mut()
                && u.rec == rec
            {
                let gone: Vec<u32> = u.links.iter().filter(|l| l.1 >= cut).map(|l| l.0).collect();
                u.links.retain(|l| l.1 < cut);
                if u.links.is_empty() {
                    e.uses.pop_back();
                }
                for link in gone {
                    let gone = e.unuse(link);
                    count!(self, links_dropped += u64::from(gone));
                    dropped |= gone;
                }
            }
            let id = e.id;
            if dropped {
                self.decoded.get_mut().purge(id);
            }
            self.tail += want;
            self.end -= want;
            self.line_open = true;
            self.carry = LineCarry::new(irregular, ends_with_lead);
            count!(self, rows_cut += want);
            self.trim_window();
            chunks.push(out);
            want = 0;
        }
        chunks.reverse();
        chunks.into_iter().flatten().collect()
    }

    /// A cut line grows again: re-encode its last live record up to the
    /// end of its cold rows (at most one segment) into the open block, so
    /// that the rows that leave the hot ring next go on after them.
    fn regrow(&mut self) {
        debug_assert!(self.open.is_none(), "a cut line with an open block");
        let Some(bi) = self.blocks.len().checked_sub(1) else {
            self.tail = 0;
            return;
        };
        let rec = self.blocks[bi].live.end - 1;
        let first = self.blocks[bi].live.start;
        let Some(parsed) = self.parsed(bi) else {
            self.tail = 0;
            return;
        };
        let skip = if bi == 0 && rec == first {
            self.head
        } else {
            0
        };
        let live_end = parsed.rows(rec) - self.tail;
        let decoded = self.decoded_keep(bi, false);
        let mut rows = Vec::with_capacity((live_end - skip) as usize);
        for row in skip..live_end {
            let mut cells = Row::new(self.width);
            self.fill_row(
                At {
                    block: bi,
                    rec,
                    row,
                },
                &parsed,
                decoded.as_deref(),
                &mut cells,
            );
            rows.push(cells);
        }
        // Whether the line began in an earlier record.
        let goes_on = if rec > first {
            Some(parsed.cont(rec - 1))
                .filter(|&c| c)
                .map(|_| parsed.ends_with_lead(rec - 1))
        } else if bi > 0 && skip == 0 {
            let prev = &self.blocks[bi - 1];
            let last = prev.live.end - 1;
            self.parsed_entry(prev)
                .filter(|p| p.cont(last))
                .map(|p| p.ends_with_lead(last))
        } else {
            None
        };
        // Take the record out, as promotion would, and push its rows again.
        let irregular = self.carry.irregular();
        let e = &mut self.blocks[bi];
        e.live.end -= 1;
        e.rows -= live_end;
        e.release(rec, false);
        if e.irregular.back() == Some(&rec) {
            e.irregular.pop_back();
        }
        let id = e.id;
        if e.live.is_empty() {
            self.blocks.pop_back();
            if self.blocks.is_empty() {
                self.head = 0;
            }
        }
        self.forget(id);
        self.tail = 0;
        self.end -= live_end - skip;
        if self.is_empty() {
            self.base = self.end;
        }
        self.line_open = goes_on.is_some();
        if let Some(lead) = goes_on {
            self.carry = LineCarry::new(irregular, lead);
        }
        count!(self, regrown_rows += rows.len() as u64);
        for row in &rows {
            self.push_row(row.stored(), row.occ);
        }
    }

    /// Whether the newest cold line ends irregular (design section 5.3).
    pub fn newest_irregular(&self) -> bool {
        if self.line_open() {
            return match &self.open {
                Some(o) => o.b.irregular(),
                None => self.carry.irregular(),
            };
        }
        if let Some(open) = &self.open
            && open.b.records() > 0
        {
            return open.irregular.back() == Some(&(open.b.records() as u32 - 1));
        }
        self.blocks
            .back()
            .is_some_and(|e| e.live.end > 0 && e.is_irregular(e.live.end - 1))
    }

    // ------------------------------------------------------------ reflow

    /// Rewrap every cold line to `to` columns as the grid's reflow would,
    /// and encode it again at that width. The newest cold line must be
    /// complete and regular, so no line runs on into the hot ring. Rows
    /// with an id at or past `below` are below the view: the result is the
    /// change their rewrap makes to the display offset. Ids start again from
    /// [`ColdStore::base`].
    pub fn reflow(&mut self, to: usize, below: u64) -> Reflowed {
        let to = to.clamp(1, codec::MAX_WIDTH);
        let from = self.width;
        self.seal();
        debug_assert!(!self.line_open(), "reflowing an open cold line");
        debug_assert_eq!(self.tail, 0, "reflowing a cut line");
        let old = mem::take(&mut self.blocks);
        let head = mem::take(&mut self.head);
        let base = self.base;
        let epoch = self.epoch;
        self.window.clear();
        self.window.want = 0..0;
        self.arena.clear();
        self.blank.take();
        self.layouts.get_mut().clear();
        self.decoded.get_mut().clear();
        self.peek.get_mut().take();
        self.scratch.get_mut().take();
        self.width = to;
        self.end = base;
        self.line_open = false;
        self.carry = LineCarry::default();
        let mut offset = 0i64;
        if from == to {
            // Nothing moves; keep the blocks.
            self.blocks = old;
            self.head = head;
            self.end = self.blocks.back().map_or(base, Entry::end);
            return Reflowed::default();
        }
        if !old.is_empty() {
            count!(self, reflows += 1);
        }
        let mut run: Vec<Row<Cell>> = Vec::new();
        let mut run_first = base;
        let mut id = base;
        let mut flush = |store: &mut ColdStore, run: &mut Vec<Row<Cell>>, run_first: u64| {
            if run.is_empty() {
                return;
            }
            let (rows, attribution) = reflow_ref(mem::take(run), from, to);
            for (j, a) in attribution.into_iter().enumerate() {
                if run_first + j as u64 >= below {
                    offset += i64::from(a);
                }
            }
            for row in &rows {
                store.push_row(&row[..], row.occ);
            }
        };
        for (bi, e) in old.iter().enumerate() {
            let mut scratch = Vec::new();
            let parsed = codec::parse_layout(&e.block, &mut scratch).map(|l| Parsed::new(l, from));
            let decoded = codec::decode_block_with(&e.block, &e.links);
            debug_assert!(
                parsed.is_some() && decoded.is_some(),
                "a cold block does not decode"
            );
            for rec in e.live.clone() {
                let rec_rows = parsed.as_ref().map_or(0, |p| p.rows(rec));
                let skip = if bi == 0 && rec == e.live.start {
                    head
                } else {
                    0
                };
                let ends_line = parsed.as_ref().is_none_or(|p| !p.cont(rec));
                let strip = e.epoch < epoch;
                let cells = decoded.as_ref().map_or(&[][..], |d| d.record(rec as usize));
                for row in skip..rec_rows {
                    let from_cell = (row as usize * from).min(cells.len());
                    let to_cell = (from_cell + from).min(cells.len());
                    let mut v: Vec<Cell> = cells[from_cell..to_cell].to_vec();
                    v.resize_with(from, Cell::default);
                    if strip {
                        for cell in &mut v {
                            cell.flags.remove(Flags::PARTIAL_WRAPLINE);
                        }
                    }
                    if !(ends_line && row + 1 == rec_rows) {
                        v[from - 1].flags.insert(Flags::WRAPLINE);
                    }
                    if run.is_empty() {
                        run_first = id;
                    }
                    run.push(Row::from_vec(v, from));
                    id += 1;
                }
                // A regular line never runs into the next one, so the rows
                // so far rewrap alone.
                if ends_line && !e.is_irregular(rec) {
                    flush(self, &mut run, run_first);
                }
            }
        }
        flush(self, &mut run, run_first);
        self.seal_if_line_closed();
        Reflowed { offset }
    }

    /// After a reflow the newest line is complete; nothing else to do but
    /// keep the open block for the rows that follow.
    fn seal_if_line_closed(&mut self) {
        debug_assert!(!self.line_open, "a reflow ended inside a line");
        self.line_open = false;
    }
}
