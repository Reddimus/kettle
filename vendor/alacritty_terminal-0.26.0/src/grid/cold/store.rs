//! The cold store: history rows older than the hot ring, kept as format 2
//! blocks (Kettle's compact scrollback design, sections 5.1, 5.3, 5.4, 5.5,
//! 5.7 and 5.8).
//!
//! Rows leave the hot ring one at a time, oldest first, into the open block
//! ([`ColdStore::push_row`]); a full block seals. Every cold row has an id:
//! the oldest live row is [`ColdStore::base`], the newest
//! [`ColdStore::end`] - 1, and a hot row that leaves the ring next takes
//! `end`. Ids only grow, except that a column change
//! ([`ColdStore::reflow`]) numbers the rows again from `base`.
//!
//! Sealed blocks are immutable and shared between clones. Beside each encoded
//! block the store keeps its live record range, non-natural line states
//! ([`rewrap::State`]), cut limits for open lines, live link uses, and the
//! records that end irregular lines. A logical line is always owned by the
//! block holding its last live record, so each block's `start..start + rows`
//! forms a monotonic `u64` prefix sum over cold rows at the active width.
//!
//! A column change ([`ColdStore::reflow`]) recounts every regular cold line
//! from layout frames alone without decoding cells or building rows for
//! ordinary lines. Only the open newest line's carry (the blocks its carried
//! cells actually overlap) and irregular runs (plus the line after each run,
//! kept as materialized rows thereafter) decode cells.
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

use std::borrow::Cow;
use std::cell::{Cell as StdCell, OnceCell, RefCell, UnsafeCell};
use std::cmp::{max, min};
use std::collections::VecDeque;
use std::mem;
use std::ops::{ControlFlow, Range};
use std::sync::Arc;

use super::codec::{
    self, Block, BlockBuilder, Caps, Decoded, K_LEAD, K_NARROW, K_WIDE, Layout, LineCarry, RecMeta,
    tag_kind,
};
use super::reference;
use super::rewrap::{self, ALL, Carry, SmallSet, State};
use super::shape::Shape;
use crate::grid::{GridCell, Row, RowEnd};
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
    /// Block version (changes when the open block grows, or when a sealed
    /// block's side table or live range changes).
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

/// Lazily allocated read caches kept out of [`ColdStore`]'s inline footprint
/// so a write-only pane pays nothing for read caches until a cold read occurs.
struct ReadCaches {
    layouts: Lru<Arc<Parsed>>,
    decoded: Lru<Arc<Decoded>>,
    peek: Option<Peeked>,
    scratch: Option<Box<Row<Cell>>>,
}

impl ReadCaches {
    fn new() -> Self {
        Self {
            layouts: Lru::new(LAYOUT_ENTRIES, true),
            decoded: Lru::new(usize::MAX, false),
            peek: None,
            scratch: None,
        }
    }
}

/// What reads need of an encoded block's layout at the store's active width:
/// cumulative active rows owned by each record, record metadata, and the cell
/// map of non-trivial records.
#[derive(Debug)]
struct Parsed {
    /// The parse. A later version of the block that only lost whole lines
    /// from its front shares it: the line cap evicts one row per line feed,
    /// and parsing the block again each time walks every record.
    layout: Arc<ParsedLayout>,
    /// Records before `start` left with those lines and own no rows.
    start: u32,
    /// `layout.before[start]`: the rows they owned, which offsets into the
    /// block no longer count.
    base: u64,
}

#[derive(Debug)]
struct ParsedLayout {
    /// `before[r]`: active rows owned by live records `< r`; one entry per
    /// record and one past the last.
    before: Vec<u64>,
    /// Per record: [`RecMeta`] (without `start`, keeping `map` pointing into
    /// `self.map`).
    recs: Vec<RecMeta>,
    map: Vec<(u8, u32)>,
}

impl Parsed {
    fn whole(before: Vec<u64>, recs: Vec<RecMeta>, map: Vec<(u8, u32)>) -> Self {
        Self {
            layout: Arc::new(ParsedLayout { before, recs, map }),
            start: 0,
            base: 0,
        }
    }

    /// This parse once the block's whole lines before record `start` are
    /// evicted, which changes no other record's rows.
    fn trimmed(&self, start: u32) -> Option<Self> {
        let base = *self.layout.before.get(start as usize)?;
        Some(Self {
            layout: self.layout.clone(),
            start: start.max(self.start),
            base: base.max(self.base),
        })
    }

    /// Active rows owned by live records `< rec`.
    fn before(&self, rec: usize) -> Option<u64> {
        let rec = rec.max(self.start as usize);
        self.layout.before.get(rec).map(|b| b - self.base)
    }

    /// The record among the first `live_end` that owns the block's row
    /// `off`, and that row's place in the record's line.
    fn locate(&self, live_end: usize, off: u64) -> Option<(usize, u64)> {
        let start = self.start as usize;
        let upto = self.layout.before.get(start..=live_end)?;
        let off = off.checked_add(self.base)?;
        let i = upto.partition_point(|&b| b <= off).checked_sub(1)?;
        Some((start + i, off - upto[i]))
    }

    /// Build a parsed index for an encoded sealed block at `active_width`.
    fn for_entry(
        layout: Layout,
        enc: &EncodedEntry,
        active_width: u32,
        is_newest_block: bool,
    ) -> Self {
        let records = layout.recs.len();
        let mut before = Vec::with_capacity(records + 1);
        let mut recs = Vec::with_capacity(records);
        let mut map = Vec::new();
        let w0 = enc.block.width() as u32;
        let live = enc.live.clone();
        let mut rows = 0u64;
        let mut seg_start: Option<u32> = None;
        let mut shape_scratch = Shape::new(w0);

        before.push(0);
        for (i, rec) in layout.recs.into_iter().enumerate() {
            let r = i as u32;
            let map_start = map.len();
            if !rec.trivial {
                map.extend_from_slice(layout.map.get(rec.map.clone()).unwrap_or(&[]));
            }
            let mut stored = rec;
            stored.map = map_start..map.len();
            recs.push(stored);

            let live_rec = r >= live.start && r < live.end;
            let mut k = 0u64;
            if live_rec {
                if seg_start.is_none() {
                    seg_start = Some(r);
                }
                let chains = enc.rec_chains_next(r, recs[i].cont);
                let is_last_of_store = is_newest_block && r + 1 == live.end;
                let ends_owned = !chains || is_last_of_store;
                if ends_owned {
                    let start = seg_start.take().unwrap_or(r);
                    if let Some(st) = enc.state_of(r) {
                        k = st.k;
                    } else if enc.written && active_width == w0 {
                        let mut sum = 0u64;
                        for j in start..=r {
                            sum = sum.saturating_add(recs[j as usize].rows(w0 as usize));
                        }
                        k = sum;
                    } else {
                        // Single-block natural line at active_width.
                        let rm = &recs[i];
                        if start == r && rm.trivial && rm.tail_empty == 0 && enc.cut_of(r).is_none()
                        {
                            k = u64::from(rm.cells).div_ceil(u64::from(active_width)).max(1);
                        } else {
                            shape_scratch.clear(w0);
                            for j in start..=r {
                                let m = &recs[j as usize];
                                let entries = map.get(m.map.clone()).unwrap_or(&[]);
                                if let Some(cut) = enc.cut_of(j) {
                                    shape_scratch.push_record_cut(
                                        m,
                                        entries,
                                        cut.reflow,
                                        cut.nonempty,
                                        cut.keep_lead,
                                        j < r,
                                    );
                                } else {
                                    shape_scratch.push_record(m, entries);
                                }
                            }
                            k = rewrap::rows_nat(&shape_scratch, 0, active_width);
                        }
                    }
                }
            }
            rows = rows.saturating_add(k);
            before.push(rows);
        }
        before.shrink_to_fit();
        map.shrink_to_fit();
        Self::whole(before, recs, map)
    }

    /// Build a parsed index for the open block (always written at `active_width`).
    fn for_open(layout: Layout, open: &Open) -> Self {
        let records = layout.recs.len();
        let width = open.b.width();
        let mut before = Vec::with_capacity(records + 1);
        let mut recs = Vec::with_capacity(records);
        let mut map = Vec::new();
        let mut rows = 0u64;
        let mut seg_start: Option<u32> = None;
        let mut first_line_done = false;

        before.push(0);
        for (i, rec) in layout.recs.into_iter().enumerate() {
            let r = i as u32;
            let map_start = map.len();
            if !rec.trivial {
                map.extend_from_slice(layout.map.get(rec.map.clone()).unwrap_or(&[]));
            }
            let mut stored = rec;
            stored.map = map_start..map.len();
            recs.push(stored);

            if seg_start.is_none() {
                seg_start = Some(r);
            }
            let ends_owned = !recs[i].cont || i + 1 == records;
            let mut k = 0u64;
            if ends_owned {
                let start = seg_start.take().unwrap_or(r);
                if !first_line_done && let Some(ol) = open.open_line.as_deref() {
                    k = ol.st.k;
                } else if let Some(st) = open.state_of(r) {
                    k = st.k;
                } else {
                    let mut sum = 0u64;
                    for j in start..=r {
                        sum = sum.saturating_add(recs[j as usize].rows(width));
                    }
                    k = sum;
                }
                first_line_done = true;
            }
            rows = rows.saturating_add(k);
            before.push(rows);
        }
        before.shrink_to_fit();
        map.shrink_to_fit();
        Self::whole(before, recs, map)
    }

    /// Bytes the parsed layout takes.
    fn bytes(&self) -> usize {
        let layout = &*self.layout;
        layout.before.capacity() * 8
            + layout.recs.capacity() * mem::size_of::<RecMeta>()
            + layout.map.capacity() * mem::size_of::<(u8, u32)>()
    }

    fn rows(&self, rec: u32) -> u64 {
        if rec < self.start {
            return 0;
        }
        let r = rec as usize;
        match (self.layout.before.get(r), self.layout.before.get(r + 1)) {
            (Some(a), Some(b)) => b - a,
            _ => 0,
        }
    }

    fn meta(&self, rec: u32) -> Option<&RecMeta> {
        self.layout.recs.get(rec as usize)
    }

    fn cont(&self, rec: u32) -> bool {
        self.meta(rec).is_some_and(|m| m.cont)
    }

    /// Record `rec`'s cell-map entries; empty for a trivial map.
    fn entries(&self, rec: u32) -> &[(u8, u32)] {
        let Some(m) = self.meta(rec) else {
            return &[];
        };
        if m.trivial {
            return &[];
        }
        self.layout.map.get(m.map.clone()).unwrap_or(&[])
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
        let cells = self.meta(rec).map_or(0, |m| m.cells);
        cells > 0 && self.kind_at(rec, u64::from(cells) - 1) == K_LEAD
    }

    /// Reflow cells contained in the first `written_prefix` stored cells of `rec`.
    fn reflow_at_written(&self, rec: u32, written_prefix: u64) -> u64 {
        let Some(m) = self.meta(rec) else {
            return 0;
        };
        if m.trivial {
            return written_prefix.min(u64::from(m.cells));
        }
        let mut wpos = 0u64;
        let mut rpos = 0u64;
        for &(tag, count) in self.entries(rec) {
            if wpos >= written_prefix {
                break;
            }
            let kind = tag_kind(tag);
            let w_per = if kind == K_WIDE { 2 } else { 1 };
            let span = u64::from(count) * w_per;
            let take = (written_prefix - wpos).min(span);
            if kind != K_LEAD {
                rpos += take;
            }
            wpos += take;
        }
        rpos
    }

    /// One past the stored position of record `rec`'s last cell that is not
    /// empty, or 0: the reflow end the record keeps, mapped back through its
    /// leading spacers (which take no reflow position).
    fn nonempty_end(&self, rec: u32) -> u64 {
        let end = u64::from(self.meta(rec).map_or(0, RecMeta::nonempty));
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

/// The links a record uses, in record-local reflow positions (`u32`, since a
/// segment holds at most `HARD_CELLS`), so head trims, tail cuts and dead
/// leading spacers can release links without decoding the block.
#[derive(Clone, Debug)]
struct RecUses {
    rec: u32,
    /// Contiguous `(link_idx, start_reflow, end_reflow)` runs of non-lead cells.
    spans: Vec<(u32, u32, u32)>,
    /// `(link_idx, reflow_x)` for `K_LEAD` cells carrying a link.
    leads: Vec<(u32, u32)>,
}

impl RecUses {
    fn is_empty(&self) -> bool {
        self.spans.is_empty() && self.leads.is_empty()
    }

    fn distinct_links(&self) -> Vec<u32> {
        let mut links: Vec<u32> = self
            .spans
            .iter()
            .map(|s| s.0)
            .chain(self.leads.iter().map(|l| l.0))
            .collect();
        links.sort_unstable();
        links.dedup();
        links
    }
}

/// Truncation metadata for a record cut by a promotion or an open-line carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecCut {
    /// Live reflow cells kept from the start of this record.
    reflow: u32,
    /// Exact reflow end of the last non-empty cell within `0..reflow`.
    nonempty: u32,
    /// Whether a `K_LEAD` cell right at `reflow` stays live for `Shape::lead_at`.
    keep_lead: bool,
    /// Treat this record as continuing into the next record (even when the
    /// immutable layout header says `!cont`).
    cont: bool,
    /// This record ends an irregular-split prefix of a resized open line whose
    /// last row wraps into the following record without joining shapes.
    split_after: bool,
}

/// An encoded sealed block and its mutable side tables.
#[derive(Clone, Debug)]
struct EncodedEntry {
    block: Arc<Block>,
    /// The block's links by table index; `None` once no live cell uses one.
    links: Vec<Option<Hyperlink>>,
    /// Live records using each link.
    counts: Vec<u32>,
    /// Records that use links, sorted by `rec`.
    uses: VecDeque<RecUses>,
    /// Records that end an irregular line, sorted by `rec`.
    irregular: VecDeque<u32>,
    /// Non-natural line states keyed by the line's ending record, sorted by `rec`.
    states: Vec<(u32, State)>,
    /// Records truncated by promotion, carry, or an irregular split, sorted by `rec`.
    cuts: Vec<(u32, RecCut)>,
    /// Live records in `block`.
    live: Range<u32>,
    /// Partial-wrap epoch the block was written in.
    epoch: u64,
    /// True while unstated lines in this block are still at `block.width()`
    /// with `written = true` (no column change has stepped them).
    written: bool,
    /// Bumped whenever `states`, `cuts`, or `live` change, so cached parsed
    /// layouts go stale.
    version: u64,
}

impl EncodedEntry {
    fn is_irregular(&self, rec: u32) -> bool {
        self.irregular.binary_search(&rec).is_ok()
    }

    fn insert_irregular(&mut self, rec: u32) {
        if let Err(i) = self.irregular.binary_search(&rec) {
            self.irregular.insert(i, rec);
        }
    }

    fn state_of(&self, rec: u32) -> Option<&State> {
        let i = self.states.binary_search_by_key(&rec, |p| p.0).ok()?;
        Some(&self.states[i].1)
    }

    fn set_state(&mut self, rec: u32, st: State) {
        match self.states.binary_search_by_key(&rec, |p| p.0) {
            Ok(i) => self.states[i].1 = st,
            Err(i) => self.states.insert(i, (rec, st)),
        }
    }

    fn remove_state(&mut self, rec: u32) -> Option<State> {
        let i = self.states.binary_search_by_key(&rec, |p| p.0).ok()?;
        Some(self.states.remove(i).1)
    }

    fn cut_of(&self, rec: u32) -> Option<RecCut> {
        let i = self.cuts.binary_search_by_key(&rec, |p| p.0).ok()?;
        Some(self.cuts[i].1)
    }

    fn set_cut(&mut self, rec: u32, cut: RecCut) {
        match self.cuts.binary_search_by_key(&rec, |p| p.0) {
            Ok(i) => self.cuts[i].1 = cut,
            Err(i) => self.cuts.insert(i, (rec, cut)),
        }
    }

    fn remove_cut(&mut self, rec: u32) -> Option<RecCut> {
        let i = self.cuts.binary_search_by_key(&rec, |p| p.0).ok()?;
        Some(self.cuts.remove(i).1)
    }

    /// Whether record `rec` chains into the next record of the same logical line.
    fn rec_chains_next(&self, rec: u32, header_cont: bool) -> bool {
        if let Some(cut) = self.cut_of(rec) {
            if cut.split_after {
                return false;
            }
            if cut.cont {
                return true;
            }
        }
        header_cont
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
        let Some(u) = uses else {
            return false;
        };
        let mut dropped = false;
        for link in u.distinct_links() {
            dropped |= self.unuse(link);
        }
        dropped
    }

    /// Prune link uses of record `rec` against the line's live reflow range
    /// `[h, l)` and live leading spacers. Returns true if any link left the
    /// block.
    #[allow(clippy::too_many_arguments)]
    fn prune_links(
        &mut self,
        rec: u32,
        rec_base: u64,
        h: u64,
        l: u64,
        written: bool,
        alive: &SmallSet,
        cold_end: u64,
        allow_lead_at_end: bool,
    ) -> bool {
        let Ok(idx) = self.uses.binary_search_by_key(&rec, |u| u.rec) else {
            return false;
        };
        let u = &mut self.uses[idx];
        let mut touched = Vec::new();
        u.spans.retain_mut(|(link, s, e)| {
            let ls = rec_base + u64::from(*s);
            let le = rec_base + u64::from(*e);
            let lo = max(ls, h);
            let hi = min(le, l);
            if lo < hi {
                *s = (lo - rec_base) as u32;
                *e = (hi - rec_base) as u32;
                true
            } else {
                touched.push(*link);
                false
            }
        });
        u.leads.retain(|&(link, x)| {
            let lx = rec_base + u64::from(x);
            let keep = if written {
                lx > h && (lx < cold_end || (allow_lead_at_end && lx == cold_end))
            } else {
                alive.contains(lx)
            };
            if !keep {
                touched.push(link);
            }
            keep
        });
        if touched.is_empty() {
            return false;
        }
        touched.sort_unstable();
        touched.dedup();
        let mut dead = Vec::new();
        for link in touched {
            let still = u.spans.iter().any(|s| s.0 == link) || u.leads.iter().any(|l| l.0 == link);
            if !still {
                dead.push(link);
            }
        }
        if u.is_empty() {
            self.uses.remove(idx);
        }
        let mut dropped = false;
        for link in dead {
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

    /// Build a sub-slice of this encoded entry covering `live` (a subset of
    /// `self.live`), sharing `Arc<Block>` and keeping only links used in `live`.
    fn slice(
        &self,
        live: Range<u32>,
        states: Vec<(u32, State)>,
        cuts: Vec<(u32, RecCut)>,
        written: bool,
    ) -> Self {
        let mut uses = VecDeque::new();
        let mut counts = vec![0u32; self.links.len()];
        for u in &self.uses {
            if u.rec >= live.start && u.rec < live.end {
                for link in u.distinct_links() {
                    if let Some(c) = counts.get_mut(link as usize) {
                        *c += 1;
                    }
                }
                uses.push_back(u.clone());
            }
        }
        let links: Vec<Option<Hyperlink>> = self
            .links
            .iter()
            .enumerate()
            .map(|(i, l)| if counts[i] > 0 { l.clone() } else { None })
            .collect();
        let irregular: VecDeque<u32> = self
            .irregular
            .iter()
            .copied()
            .filter(|&r| r >= live.start && r < live.end)
            .collect();
        Self {
            block: self.block.clone(),
            links,
            counts,
            uses,
            irregular,
            states,
            cuts,
            live,
            epoch: self.epoch,
            written,
            version: self.version + 1,
        }
    }
}

/// Materialized rows kept after a column change rewrapped an irregular run.
#[derive(Clone, Debug)]
struct RawEntry {
    rows: VecDeque<Row<Cell>>,
    /// Whether the last logical line in `rows` is irregular, so a later column
    /// change must include the following line with this run.
    last_irregular: bool,
}

#[derive(Clone, Debug)]
enum BlockKind {
    Encoded(Box<EncodedEntry>),
    Raw(RawEntry),
}

/// One sealed entry in [`ColdStore::blocks`]: either an encoded block or a
/// materialized irregular run.
#[derive(Clone, Debug)]
struct Entry {
    id: u64,
    /// First active cold row id owned by this entry.
    start: u64,
    /// Active cold rows owned by this entry.
    rows: u64,
    kind: BlockKind,
}

impl Entry {
    #[inline]
    fn end(&self) -> u64 {
        self.start + self.rows
    }

    fn as_encoded(&self) -> Option<&EncodedEntry> {
        match &self.kind {
            BlockKind::Encoded(e) => Some(e),
            BlockKind::Raw(_) => None,
        }
    }

    fn as_encoded_mut(&mut self) -> Option<&mut EncodedEntry> {
        match &mut self.kind {
            BlockKind::Encoded(e) => Some(e),
            BlockKind::Raw(_) => None,
        }
    }
}

/// State of an open line that started in sealed blocks and continues into the
/// open block while carrying a non-natural state (head trim or `!written`).
#[derive(Clone, Debug)]
struct OpenLineCarry {
    st: State,
    /// Reflow position of the next cell to be pushed into the open block.
    reflow_pos: u64,
}

/// The block being written (always at the store's active width).
#[derive(Clone)]
struct Open {
    id: u64,
    b: BlockBuilder,
    /// A record is open: its rows are in `b` but it is not closed.
    rec_open: bool,
    /// Rows of the open record.
    rec_rows: u32,
    /// Total reflow cells of the current logical line inside this open block
    /// when `open_line` is `None`.
    line_reflow: u64,
    /// Links the open record uses, in record-local reflow positions.
    rec_spans: Vec<(u32, u32, u32)>,
    rec_leads: Vec<(u32, u32)>,
    /// Active rows owned by this open block (including `open_line`).
    rows: u64,
    counts: Vec<u32>,
    uses: Vec<RecUses>,
    irregular: Vec<u32>,
    states: Vec<(u32, State)>,
    open_line: Option<Box<OpenLineCarry>>,
    start: u64,
    /// The first row whose cells the block holds: the rows before it are
    /// the carried open line's, in sealed blocks.
    own_start: u64,
    epoch: u64,
    /// Changes with every row, so cached reads of the block go stale.
    version: u64,
}

impl Open {
    fn state_of(&self, rec: u32) -> Option<&State> {
        let i = self.states.binary_search_by_key(&rec, |p| p.0).ok()?;
        Some(&self.states[i].1)
    }

    fn set_state(&mut self, rec: u32, st: State) {
        match self.states.binary_search_by_key(&rec, |p| p.0) {
            Ok(i) => self.states[i].1 = st,
            Err(i) => self.states.insert(i, (rec, st)),
        }
    }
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
    ($store:expr, $field:ident . $sub:ident += $value:expr) => {{
        let value = $value;
        #[cfg(any(test, feature = "fuzzing"))]
        {
            $store.stats.$field.$sub += value;
        }
        #[cfg(not(any(test, feature = "fuzzing")))]
        let _ = value;
    }};
}

/// Blocks decoded and rows built for one cause during resize or promotion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeCounts {
    pub blocks: u64,
    pub rows: u64,
}

impl DecodeCounts {
    pub fn add(&mut self, other: &DecodeCounts) {
        self.blocks += other.blocks;
        self.rows += other.rows;
    }
}

/// What a store has done, for tests and measurements (test and fuzzing
/// builds only; a product build reports zeros).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub rows_pushed: u64,
    pub blocks_sealed: u64,
    pub rows_evicted: u64,
    /// Evictions that cut into a line, leaving the rest of it.
    pub head_trims: u64,
    pub records_promoted: u64,
    /// Column changes that stepped cold rows.
    pub reflows: u64,
    pub irregular_lines: u64,
    /// Links that left a block once no live cell used them.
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
    /// Sealed blocks' layouts parsed on read cache misses.
    pub layouts_parsed: u64,
    /// Blocks decoded and rows built during resize for the open line's carry.
    pub reflow_carry: DecodeCounts,
    /// Blocks decoded and rows built during resize for irregular runs.
    pub reflow_irregular: DecodeCounts,
    /// Blocks decoded and rows built during resize for ordinary regular lines.
    pub reflow_ordinary: DecodeCounts,
    /// Blocks decoded and rows built during promotion.
    pub promote: DecodeCounts,
    /// Total blocks overlapped by open-line carries during resize.
    pub carry_overlap_blocks: u64,
    /// Non-empty carries handed to the hot pass.
    pub carries: u64,
    /// Lone leading-spacer carries handed to the hot pass.
    pub spacer_carries: u64,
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
        self.layouts_parsed += other.layouts_parsed;
        self.reflow_carry.add(&other.reflow_carry);
        self.reflow_irregular.add(&other.reflow_irregular);
        self.reflow_ordinary.add(&other.reflow_ordinary);
        self.promote.add(&other.promote);
        self.carry_overlap_blocks += other.carry_overlap_blocks;
        self.carries += other.carries;
        self.spacer_carries += other.spacer_carries;
    }
}

/// What a column change did to the cold rows: the display-offset change from
/// rows below the anchor, and the open newest line's carry into the hot pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reflowed {
    /// The change to the display offset from rows below the anchor.
    pub offset: i64,
    /// Cells (fewer than one row at the new width) to start the hot pass.
    pub carry: Vec<Cell>,
}

/// The cold rows of a grid of [`Cell`]s. See the module documentation.
pub struct ColdStore {
    caps: Caps,
    /// The active width of the grid (and of the open block, if any).
    width: usize,
    blocks: VecDeque<Entry>,
    open: Option<Box<Open>>,
    base: u64,
    end: u64,
    /// The newest cold line goes on in the hot ring.
    line_open: bool,
    /// The open newest cold line's last cold row ends with a leading spacer,
    /// so the first hot cell is wide even if its original record left the store.
    open_ends_lead: bool,
    /// The newest line's regularity state, to resume it in a new block.
    carry: LineCarry,
    /// Cached reflow end of a sealed continuing open line so `open_block`
    /// resumes multi-block open lines in O(1) without walking prefix blocks.
    open_reflow_pos: Option<u64>,
    /// Partial-wrap epoch: blocks written in an earlier one read without
    /// `PARTIAL_WRAPLINE`.
    epoch: u64,
    next_id: u64,
    window: Window,
    arena: Arena,
    /// Lazily allocated read caches (layouts, decoded blocks, open peek,
    /// visit scratch row).
    caches: RefCell<Option<Box<ReadCaches>>>,
    fallback_reads: StdCell<u64>,
    /// The blank row a fallback read gets once the arena is full.
    blank: OnceCell<Box<Row<Cell>>>,
    #[cfg(any(test, feature = "fuzzing"))]
    stats: Stats,
    #[cfg(any(test, feature = "fuzzing"))]
    blocks_decoded: StdCell<u64>,
    #[cfg(any(test, feature = "fuzzing"))]
    layouts_parsed: StdCell<u64>,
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
            base: self.base,
            end: self.end,
            line_open: self.line_open,
            open_ends_lead: self.open_ends_lead,
            carry: self.carry,
            open_reflow_pos: self.open_reflow_pos,
            epoch: self.epoch,
            next_id: self.next_id,
            window: self.window.clone(),
            arena: Arena::default(),
            caches: RefCell::new(None),
            fallback_reads: StdCell::new(0),
            blank: OnceCell::new(),
            #[cfg(any(test, feature = "fuzzing"))]
            stats: self.stats,
            #[cfg(any(test, feature = "fuzzing"))]
            blocks_decoded: StdCell::new(self.blocks_decoded.get()),
            #[cfg(any(test, feature = "fuzzing"))]
            layouts_parsed: StdCell::new(self.layouts_parsed.get()),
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
            .field("line_open", &self.line_open)
            .field("open_ends_lead", &self.open_ends_lead)
            .finish_non_exhaustive()
    }
}

/// Where a cold row lives inside an encoded block (the line's ending record
/// and the row index within that line).
#[derive(Clone, Copy, Debug)]
struct At {
    /// Index into `blocks`, or `blocks.len()` for `open`.
    block: usize,
    /// The line's ending record in `block`.
    rec: u32,
    /// The row within the line (`0..st.k`).
    row: u64,
}

/// One segment of a logical line, with its written and reflow ranges within
/// the line.
#[derive(Clone, Copy, Debug)]
struct Seg {
    block: usize,
    rec: u32,
    epoch: u64,
    reflow_start: u64,
    reflow_end: u64,
    written_start: u64,
    written_end: u64,
}

/// A resolved encoded line: its segments, shape, active state, and flags.
struct ResolvedLine<'a> {
    segs: Vec<Seg>,
    shape: Shape,
    st: Cow<'a, State>,
    open: bool,
    split_open: bool,
    irregular: bool,
}

/// Whether `rows` (oldest first, at width `w`) is regular: layout flags sit
/// only where printing and reflow put them.
fn is_regular_rows(rows: &[&Row<Cell>], w: usize, complete: bool) -> bool {
    let k = rows.len();
    for (r, row) in rows.iter().enumerate() {
        if row.len() != w {
            return false;
        }
        let wraps = r + 1 < k || !complete;
        let stored = row.stored();
        let last = w - 1;
        for (c, cell) in row.into_iter().enumerate() {
            if c >= stored.len() && !wraps {
                // Remaining cells of a compact non-wrapping row are default.
                break;
            }
            let f = cell.flags;
            let row_end = c == last;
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
                    || !row[Column(c + 1)].flags.contains(Flags::WIDE_CHAR_SPACER))
            {
                return false;
            }
            if f.contains(Flags::WIDE_CHAR_SPACER)
                && (c == 0 || !row[Column(c - 1)].flags.contains(Flags::WIDE_CHAR))
            {
                return false;
            }
        }
    }
    true
}

/// Whether a single newly pushed row `cells` (compact or full, at width `w`)
/// is regular on its own and satisfies `prev_lead`.
fn is_regular_single_row(cells: &[Cell], w: usize, wraps: bool, prev_lead: bool) -> bool {
    if prev_lead
        && !cells
            .first()
            .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR))
    {
        return false;
    }
    let last = w - 1;
    let end = cells.len().min(w);
    if wraps && end != w {
        return false;
    }
    for (c, cell) in cells[..end].iter().enumerate() {
        let f = cell.flags;
        let row_end = c == last;
        if f.contains(Flags::WRAPLINE) != (row_end && wraps) {
            return false;
        }
        if f.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            && (!(row_end && wraps) || f.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER))
        {
            return false;
        }
        if f.contains(Flags::WIDE_CHAR)
            && (f.contains(Flags::WIDE_CHAR_SPACER)
                || c + 1 >= end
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
    true
}

/// Whether the last logical line inside `rows` (a [`RawEntry`]) is irregular.
fn is_last_line_irregular(rows: &VecDeque<Row<Cell>>, open: bool) -> bool {
    let Some(last) = rows.back() else {
        return false;
    };
    let w = last.len();
    if w == 0 {
        return false;
    }
    let mut start = rows.len() - 1;
    while start > 0
        && rows[start - 1][Column(w - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    {
        start -= 1;
    }
    let slice: Vec<&Row<Cell>> = rows.range(start..).collect();
    !is_regular_rows(&slice, w, !open)
}

/// Scan `cells` (a record's decoded written cells) up to `reflow_limit` reflow
/// cells (matching `meta` and `entries`) and return the exact reflow end of
/// the last cell that is not `GridCell::is_empty`.
fn cut_nonempty_from_cells(
    meta: &RecMeta,
    entries: &[(u8, u32)],
    cells: &[Cell],
    reflow_limit: u32,
) -> u32 {
    if reflow_limit == 0 {
        return 0;
    }
    if meta.nonempty() <= reflow_limit {
        return meta.nonempty();
    }
    let target = u64::from(reflow_limit);
    let mut wpos = 0usize;
    let mut rpos = 0u64;
    let mut last_nonempty = 0u64;
    if meta.trivial {
        let end = (target as usize).min(cells.len());
        for (i, cell) in cells[..end].iter().enumerate().rev() {
            if !cell.is_empty() {
                return (i + 1) as u32;
            }
        }
        return 0;
    }
    for &(tag, count) in entries {
        if rpos >= target {
            break;
        }
        let kind = tag_kind(tag);
        if kind == K_LEAD {
            wpos = wpos.saturating_add(count as usize);
            continue;
        }
        let per = if kind == K_WIDE { 2u64 } else { 1u64 };
        let take_cells = (u64::from(count) * per).min(target - rpos);
        let end_w = (wpos + take_cells as usize).min(cells.len());
        for (off, cell) in cells[wpos..end_w].iter().enumerate() {
            if !cell.is_empty() {
                last_nonempty = rpos + off as u64 + 1;
            }
        }
        wpos += take_cells as usize;
        rpos += take_cells;
    }
    last_nonempty as u32
}

impl ColdStore {
    /// An empty store for rows of `width` cells.
    pub fn new(width: usize, caps: Caps) -> Self {
        Self {
            caps,
            width: width.clamp(1, codec::MAX_WIDTH),
            blocks: VecDeque::new(),
            open: None,
            base: 0,
            end: 0,
            line_open: false,
            open_ends_lead: false,
            carry: LineCarry::default(),
            open_reflow_pos: None,
            epoch: 0,
            next_id: 0,
            window: Window::default(),
            arena: Arena::default(),
            caches: RefCell::new(None),
            fallback_reads: StdCell::new(0),
            blank: OnceCell::new(),
            #[cfg(any(test, feature = "fuzzing"))]
            stats: Stats::default(),
            #[cfg(any(test, feature = "fuzzing"))]
            blocks_decoded: StdCell::new(0),
            #[cfg(any(test, feature = "fuzzing"))]
            layouts_parsed: StdCell::new(0),
        }
    }

    /// What the store has done.
    pub fn stats(&self) -> Stats {
        #[cfg(any(test, feature = "fuzzing"))]
        return Stats {
            blocks_decoded: self.blocks_decoded.get(),
            layouts_parsed: self.layouts_parsed.get(),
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

    /// Cold rows at the active width.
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
        self.caches
            .borrow()
            .as_deref()
            .map_or(0, |c| c.decoded.bytes)
    }

    /// Rows the view window holds.
    pub fn window_rows(&self) -> usize {
        self.window.rows.len()
    }

    /// Sealed blocks (encoded and raw), for tests and measurements.
    pub fn sealed_blocks(&self) -> usize {
        self.blocks.len()
    }

    /// Stored non-natural line states across all sealed blocks, for tests.
    pub fn stored_states(&self) -> usize {
        self.blocks
            .iter()
            .filter_map(|e| e.as_encoded())
            .map(|e| e.states.len())
            .sum()
    }

    /// Bytes the store holds for its rows: compressed frames, link strings,
    /// irregular rows, and index entries (not the view window or caches).
    pub fn stored_bytes(&self) -> usize {
        let mut bytes = 0;
        for e in &self.blocks {
            bytes += mem::size_of::<Entry>();
            match &e.kind {
                BlockKind::Encoded(enc) => {
                    bytes += mem::size_of::<EncodedEntry>()
                        + mem::size_of::<Block>()
                        + enc.block.frame_bytes();
                    bytes += enc.links.capacity() * mem::size_of::<Option<Hyperlink>>()
                        + enc.counts.capacity() * mem::size_of::<u32>()
                        + enc.irregular.capacity() * mem::size_of::<u32>()
                        + enc.cuts.capacity() * mem::size_of::<(u32, RecCut)>()
                        + enc.states.capacity() * mem::size_of::<(u32, State)>()
                        + enc.uses.capacity() * mem::size_of::<RecUses>();
                    for (_, st) in &enc.states {
                        bytes += st.alive.heap_bytes();
                    }
                    for u in &enc.uses {
                        bytes += u.spans.capacity() * mem::size_of::<(u32, u32, u32)>()
                            + u.leads.capacity() * mem::size_of::<(u32, u32)>();
                    }
                    for link in enc.links.iter().flatten() {
                        bytes += link.id().len() + link.uri().len();
                    }
                }
                BlockKind::Raw(raw) => {
                    for row in &raw.rows {
                        bytes +=
                            mem::size_of::<Row<Cell>>() + row.capacity() * mem::size_of::<Cell>();
                    }
                }
            }
        }
        if let Some(open) = &self.open {
            bytes += open.b.text_len() + open.b.attr_len();
            bytes += open.states.capacity() * mem::size_of::<(u32, State)>();
            for (_, st) in &open.states {
                bytes += st.alive.heap_bytes();
            }
            if let Some(ol) = open.open_line.as_deref() {
                bytes += ol.st.alive.heap_bytes();
            }
        }
        bytes
    }

    // ------------------------------------------------------------ cache helpers

    fn with_caches<R>(&self, f: impl FnOnce(&mut ReadCaches) -> R) -> R {
        let mut guard = self.caches.borrow_mut();
        let caches = guard.get_or_insert_with(|| Box::new(ReadCaches::new()));
        f(caches)
    }

    fn clear_caches(&mut self) {
        if let Some(c) = self.caches.get_mut().as_deref_mut() {
            c.layouts.clear();
            c.decoded.clear();
            c.peek = None;
            c.scratch = None;
        }
    }

    fn purge_layout(&mut self, id: u64) {
        if let Some(c) = self.caches.get_mut().as_deref_mut() {
            c.layouts.purge(id);
        }
    }

    fn purge_decoded(&mut self, id: u64) {
        if let Some(c) = self.caches.get_mut().as_deref_mut() {
            c.decoded.purge(id);
        }
    }

    fn forget(&mut self, id: u64) {
        if let Some(c) = self.caches.get_mut().as_deref_mut() {
            c.layouts.purge(id);
            c.decoded.purge(id);
        }
    }

    // ------------------------------------------------------------ writing

    fn open_block(&mut self) -> &mut Open {
        if self.open.is_none() {
            let mut b = BlockBuilder::new(self.width);
            let mut start = self.end;
            let mut open_line: Option<Box<OpenLineCarry>> = None;

            let cached_reflow = self.open_reflow_pos.take();
            if self.line_open {
                b.resume_line(self.carry);
                if let Some(bi) = self.blocks.len().checked_sub(1)
                    && let Some(enc) = self.blocks[bi].as_encoded()
                {
                    let end_rec = enc.live.end - 1;
                    let fast = cached_reflow.and_then(|prev_e| {
                        let st = if let Some(st) = enc.state_of(end_rec) {
                            let mut st = st.clone();
                            st.l = ALL;
                            st
                        } else if bi == 0 {
                            let prev_k = self.parsed_entry_idx(bi)?.rows(end_rec);
                            State {
                                h: 0,
                                k: prev_k,
                                l: ALL,
                                written: enc.written
                                    && self.width as u32 == enc.block.width() as u32,
                                alive: SmallSet::new(),
                            }
                        } else {
                            return None;
                        };
                        Some((st.k, prev_e, st))
                    });
                    let resolved = fast.or_else(|| {
                        let r = self.resolve_line(bi, end_rec)?;
                        let prev_k = r.st.k;
                        let prev_e = if r.st.written && self.width as u32 == r.shape.w0 {
                            r.shape.d
                        } else {
                            r.shape.boundary(r.st.h, r.st.k, self.width as u32)
                        };
                        let mut st = r.st.into_owned();
                        st.l = ALL;
                        Some((prev_k, prev_e, st))
                    });
                    if let Some((prev_k, prev_e, st)) = resolved {
                        // Move row ownership of the continuing open line to `open`.
                        let e = &mut self.blocks[bi];
                        let eid = e.id;
                        e.rows -= prev_k;
                        start = e.end();
                        let enc = e.as_encoded_mut().unwrap();
                        enc.remove_state(end_rec);
                        if enc.irregular.back() == Some(&end_rec) {
                            enc.irregular.pop_back();
                        }
                        enc.version += 1;
                        open_line = Some(Box::new(OpenLineCarry {
                            st,
                            reflow_pos: prev_e,
                        }));
                        self.purge_layout(eid);
                    }
                }
            }

            let initial_rows = open_line.as_ref().map_or(0, |ol| ol.st.k);
            self.open = Some(Box::new(Open {
                id: self.next_id,
                b,
                rec_open: false,
                rec_rows: 0,
                line_reflow: 0,
                rec_spans: Vec::new(),
                rec_leads: Vec::new(),
                rows: initial_rows,
                counts: Vec::new(),
                uses: Vec::new(),
                irregular: Vec::new(),
                states: Vec::new(),
                open_line,
                start,
                own_start: self.end,
                epoch: self.epoch,
                version: 0,
            }));
            self.next_id += 1;
        }
        self.open.as_mut().unwrap()
    }

    /// Verify structural invariants (block row prefix sums and parsed layout
    /// agreement) for tests and fuzzing.
    #[cfg(any(test, feature = "fuzzing"))]
    pub fn check_invariants(&self) {
        let mut cur = self.base;
        for (bi, e) in self.blocks.iter().enumerate() {
            assert_eq!(e.start, cur, "block {bi} start {} != cursor {cur}", e.start);
            cur += e.rows;
            if let Some(enc) = e.as_encoded() {
                let is_newest = bi + 1 == self.blocks.len() && self.open.is_none();
                let mut scratch = Vec::new();
                if let Some(layout) = codec::parse_layout(&enc.block, &mut scratch) {
                    let parsed = Parsed::for_entry(layout, enc, self.width as u32, is_newest);
                    assert_eq!(
                        parsed.before(enc.live.end as usize),
                        Some(e.rows),
                        "block {bi}/{} rows {} != parsed {:?} (open={} live={:?} written={} w={} w0={} states={:?} cuts={:?})",
                        self.blocks.len(),
                        e.rows,
                        parsed.before(enc.live.end as usize),
                        self.open.is_some(),
                        enc.live,
                        enc.written,
                        self.width,
                        enc.block.width(),
                        enc.states,
                        enc.cuts,
                    );
                    if e.rows == 0 {
                        assert!(bi + 1 < self.blocks.len() || self.open.is_some());
                        assert!(!enc.live.is_empty());
                        assert!(
                            enc.live
                                .clone()
                                .all(|r| enc.rec_chains_next(r, parsed.cont(r)))
                        );
                    }
                    // A cached layout, a trimmed one included, reads as a new parse.
                    let key = Key {
                        id: e.id,
                        version: enc.version,
                    };
                    let cached = self.caches.borrow().as_deref().and_then(|c| {
                        c.layouts
                            .entries
                            .iter()
                            .find(|entry| entry.0 == key)
                            .map(|entry| entry.1.clone())
                    });
                    if let Some(cached) = cached {
                        for rec in 0..=enc.live.end as usize {
                            assert_eq!(
                                cached.before(rec),
                                parsed.before(rec),
                                "block {bi} cached layout at record {rec}"
                            );
                        }
                    }
                }
            }
        }
        if let Some(o) = self.open.as_deref() {
            assert_eq!(o.start, cur, "open start {} != {cur}", o.start);
            cur += o.rows;
            assert!(
                self.open_reflow_pos.is_none(),
                "open_reflow_pos must be None while open block exists"
            );
        } else if let Some(cached) = self.open_reflow_pos {
            assert!(
                self.line_open,
                "open_reflow_pos set without continuing open line"
            );
            if let Some(bi) = self.blocks.len().checked_sub(1)
                && let Some(enc) = self.blocks[bi].as_encoded()
            {
                let end_rec = enc.live.end - 1;
                if let Some(r) = self.resolve_line(bi, end_rec) {
                    let expected = if r.st.written && self.width as u32 == r.shape.w0 {
                        r.shape.d
                    } else {
                        r.shape.boundary(r.st.h, r.st.k, self.width as u32)
                    };
                    assert_eq!(
                        cached, expected,
                        "open_reflow_pos {cached} != expected {expected}"
                    );
                }
            }
        }
        assert_eq!(cur, self.end, "sum {cur} != end {}", self.end);
    }

    /// Replace the sealed blocks with `copies` distinct deep copies (each with
    /// its own block allocation so they do not share cache lines), for 10M-line
    /// cold-pass timing tests.
    #[cfg(test)]
    pub(crate) fn repeat_sealed_distinct(&mut self, copies: usize) {
        self.seal();
        self.open_reflow_pos = None;
        self.window.clear();
        self.arena.clear();
        self.clear_caches();
        let template: Vec<Entry> = mem::take(&mut self.blocks).into();
        let mut out = VecDeque::with_capacity(template.len() * copies);
        let mut cursor = self.base;
        for _ in 0..copies {
            for e in &template {
                let id = self.next_id;
                self.next_id += 1;
                let kind = match &e.kind {
                    BlockKind::Encoded(enc) => {
                        let mut c = (**enc).clone();
                        c.block = Arc::new((*enc.block).clone());
                        BlockKind::Encoded(Box::new(c))
                    }
                    BlockKind::Raw(raw) => BlockKind::Raw(raw.clone()),
                };
                out.push_back(Entry {
                    id,
                    start: cursor,
                    rows: e.rows,
                    kind,
                });
                cursor += e.rows;
            }
        }
        self.blocks = out;
        self.end = cursor;
    }

    /// Append the row leaving the hot ring: `cells` at the store's width,
    /// or the cells a compact row stores (every later one is default), and
    /// `occ` as [`Row`] keeps it. Its last cell's `WRAPLINE` says whether
    /// its line goes on; a row that wraps is never compact.
    pub fn push_row(&mut self, cells: &[Cell], occ: usize) {
        let width = self.width;
        debug_assert!(cells.len() <= width, "a row of another width");
        let wraps = cells
            .get(width - 1)
            .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
        let ends_lead = wraps
            && cells[width - 1]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER);

        // If continuing an open line that lives in a materialized irregular
        // entry, append directly to that RawEntry so a line never mixes raw
        // and encoded segments.
        if self.line_open
            && self.open.is_none()
            && let Some(back) = self.blocks.back_mut()
            && let BlockKind::Raw(raw) = &mut back.kind
        {
            let id = self.end;
            let mut row = Row::new(width);
            row.refill(|r| {
                r.extend_from_slice(cells);
                r.resize_with(width, Cell::default);
            });
            raw.rows.push_back(row);
            back.rows += 1;
            self.end += 1;
            self.line_open = wraps;
            self.open_ends_lead = ends_lead;
            self.open_reflow_pos = None;
            if wraps {
                raw.last_irregular = is_last_line_irregular(&raw.rows, true);
            } else {
                raw.last_irregular = is_last_line_irregular(&raw.rows, false);
                self.carry = LineCarry::default();
            }
            count!(self, rows_pushed += 1);
            count!(self, compact_rows += u64::from(cells.len() < width));
            self.offer(id, cells);
            return;
        }

        // Handle continuing a cut or resized open line before opening `self.open`.
        if self.line_open && self.open.is_none() {
            if let Some(bi) = self.blocks.len().checked_sub(1)
                && let Some(enc) = self.blocks[bi].as_encoded()
            {
                let end_rec = enc.live.end - 1;
                let has_cut = enc.cut_of(end_rec).is_some();
                let st_ref = enc.state_of(end_rec);
                let st_written = st_ref.map_or(enc.written, |st| st.written);
                let st_h = st_ref.map_or(0, |st| st.h);
                let already_irregular = enc.is_irregular(end_rec);
                if (!st_written || st_h > 0)
                    && !already_irregular
                    && !is_regular_single_row(cells, width, wraps, self.open_ends_lead)
                {
                    // A resized or head-trimmed regular open line just received
                    // an irregular row: split here so its reflow-space state
                    // stays exact and the next column change merges both halves
                    // through the reference loop. Check this before
                    // `regrow_written` so a head-trimmed cut prefix cannot flip
                    // irregular without splitting and mix reflow/written `h`.
                    self.split_resized_open_irregular(bi, end_rec);
                } else if has_cut && st_written && enc.block.width() == width {
                    // Cut at its written width: re-encode only the last live
                    // record into the open block, preserving any earlier
                    // segment chain and head trim.
                    self.regrow_written();
                } else if !st_written
                    && let Some(parsed) = self.parsed_entry_idx(bi)
                    && !enc.rec_chains_next(end_rec, parsed.cont(end_rec))
                {
                    // Ensure the last record chains into the new open block.
                    let new_cut = if let Some(mut c) = enc.cut_of(end_rec) {
                        c.cont = true;
                        c.split_after = false;
                        Some(c)
                    } else {
                        parsed.meta(end_rec).map(|meta| {
                            let reflow = meta.reflow();
                            let nonempty = meta.nonempty();
                            let keep_lead = self.open_ends_lead
                                && self
                                    .resolve_line(bi, end_rec)
                                    .is_some_and(|line| line.st.alive.contains(line.shape.d));
                            RecCut {
                                reflow,
                                nonempty,
                                keep_lead,
                                cont: true,
                                split_after: false,
                            }
                        })
                    };
                    if let Some(cut) = new_cut {
                        let id = self.blocks[bi].id;
                        let enc = self.blocks[bi].as_encoded_mut().unwrap();
                        enc.set_cut(end_rec, cut);
                        enc.version += 1;
                        self.purge_layout(id);
                    }
                }
            }
        } else if self.line_open
            && let Some(open) = self.open.as_ref()
            && !open.b.irregular()
            && open
                .open_line
                .as_deref()
                .is_some_and(|ol| !ol.st.written || ol.st.h > 0)
            && !is_regular_single_row(cells, width, wraps, self.open_ends_lead)
        {
            // A resized or head-trimmed regular open line already continuing
            // inside `self.open` just received an irregular row: seal the
            // regular prefix so far and start a split boundary before this row.
            self.seal();
            if let Some(bi) = self.blocks.len().checked_sub(1)
                && let Some(enc) = self.blocks[bi].as_encoded()
            {
                let end_rec = enc.live.end - 1;
                self.split_resized_open_irregular(bi, end_rec);
            }
        }

        let caps = self.caps;
        let line_open = self.line_open;
        let id = self.end;
        let open = self.open_block();
        if !open.rec_open {
            if !line_open {
                open.b.begin_line();
                open.line_reflow = 0;
            }
            open.b.begin_record();
            open.rec_open = true;
            open.rec_rows = 0;
            open.rec_spans.clear();
            open.rec_leads.clear();
        }
        let reflow_before = open.b.rec_reflow();
        open.b.push_cells(cells, occ, wraps);
        let reflow_after = open.b.rec_reflow();
        let row_reflow = reflow_after - reflow_before;
        if open.b.row_linked() {
            let end = codec::stored_end(cells, occ.min(cells.len()), wraps);
            let mut rpos = reflow_before as u32;
            for (i, cell) in cells[..end].iter().enumerate() {
                let f = cell.flags;
                let is_lead = !f.contains(Flags::WIDE_CHAR)
                    && f.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                    && wraps
                    && i == width - 1;
                let link = cell
                    .link_allocation()
                    .and_then(|alloc| open.b.link_index(alloc));
                if is_lead {
                    if let Some(index) = link {
                        open.rec_leads.push((index, rpos));
                    }
                } else {
                    if let Some(index) = link {
                        match open.rec_spans.iter_mut().rev().find(|s| s.0 == index) {
                            Some(s) if s.2 == rpos => s.2 = rpos + 1,
                            _ => open.rec_spans.push((index, rpos, rpos + 1)),
                        }
                    }
                    rpos += 1;
                }
            }
            debug_assert_eq!(u64::from(rpos), reflow_after, "reflow link offset drift");
        }
        if let Some(ol) = open.open_line.as_deref_mut() {
            ol.st.k += 1;
            ol.reflow_pos += row_reflow;
            if !ol.st.written && ends_lead {
                ol.st.alive.insert(ol.reflow_pos);
            }
        } else {
            open.line_reflow += row_reflow;
        }
        open.rec_rows += 1;
        open.rows += 1;
        open.version += 1;
        self.end += 1;
        count!(self, rows_pushed += 1);
        count!(self, compact_rows += u64::from(cells.len() < width));
        self.line_open = wraps;
        self.open_ends_lead = ends_lead;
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

    /// Mark the resized open line ending at `(bi, end_rec)` as an irregular
    /// split boundary so the incoming irregular row starts its own record and
    /// the next column change merges them through the reference loop.
    fn split_resized_open_irregular(&mut self, bi: usize, end_rec: u32) {
        let Some(parsed) = self.parsed_entry_idx(bi) else {
            return;
        };
        let Some(meta) = parsed.meta(end_rec) else {
            return;
        };
        let id = self.blocks[bi].id;
        let enc = self.blocks[bi].as_encoded_mut().unwrap();
        let cut = match enc.cut_of(end_rec) {
            Some(mut c) => {
                c.cont = false;
                c.split_after = true;
                c
            }
            None => RecCut {
                reflow: meta.reflow(),
                nonempty: meta.nonempty(),
                keep_lead: self.open_ends_lead,
                cont: false,
                split_after: true,
            },
        };
        enc.set_cut(end_rec, cut);
        enc.insert_irregular(end_rec);
        enc.version += 1;
        self.purge_layout(id);
        self.line_open = false;
        self.open_ends_lead = false;
        self.carry = LineCarry::default();
        self.open_reflow_pos = None;
        count!(self, irregular_lines += 1);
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
        let u = RecUses {
            rec,
            spans: mem::take(&mut open.rec_spans),
            leads: mem::take(&mut open.rec_leads),
        };
        debug_assert_eq!(
            u.distinct_links(),
            {
                let mut b = open.b.record_links().to_vec();
                b.sort_unstable();
                b
            },
            "the links a record uses"
        );
        if !u.is_empty() {
            open.counts.resize(open.b.links().len(), 0);
            for link in u.distinct_links() {
                open.counts[link as usize] += 1;
            }
            open.uses.push(u);
        }
        if !cont {
            if open.b.irregular() {
                open.irregular.push(rec);
            }
            if let Some(ol) = open.open_line.take() {
                open.set_state(rec, ol.st);
            }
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
        if let Some(c) = self.caches.get_mut().as_deref_mut() {
            c.peek = None;
            c.layouts.purge(open.id);
            c.decoded.purge(open.id);
        }
        if open.b.is_empty() {
            return;
        }
        let records = open.b.records() as u32;
        if self.line_open {
            self.carry = open.b.line_carry();
            if open.b.irregular() && open.irregular.last() != Some(&(records - 1)) {
                open.irregular.push(records - 1);
            }
            if let Some(ol) = open.open_line.take() {
                self.open_reflow_pos = Some(ol.reflow_pos);
                open.set_state(records - 1, ol.st);
            } else {
                self.open_reflow_pos = Some(open.line_reflow);
            }
        } else {
            self.open_reflow_pos = None;
        }
        count!(self, blocks_sealed += 1);
        let mut block = open.b.seal();
        let links: Vec<Option<Hyperlink>> = block.take_links().into_iter().map(Some).collect();
        let mut counts = open.counts;
        counts.resize(links.len(), 0);
        self.blocks.push_back(Entry {
            id: open.id,
            start: open.start,
            rows: open.rows,
            kind: BlockKind::Encoded(Box::new(EncodedEntry {
                block: Arc::new(block),
                links,
                counts,
                uses: open.uses.into(),
                irregular: open.irregular.into(),
                states: open.states,
                cuts: Vec::new(),
                live: 0..records,
                epoch: open.epoch,
                written: true,
                version: 0,
            })),
        });
    }

    // ------------------------------------------------------------ reading

    fn parsed_entry_idx(&self, bi: usize) -> Option<Arc<Parsed>> {
        let e = self.blocks.get(bi)?;
        let enc = e.as_encoded()?;
        let is_newest = bi + 1 == self.blocks.len() && self.open.is_none();
        let key = Key {
            id: e.id,
            version: enc.version,
        };
        if let Some(p) = self.with_caches(|c| c.layouts.get(key)) {
            return Some(p);
        }
        #[cfg(any(test, feature = "fuzzing"))]
        self.layouts_parsed.set(self.layouts_parsed.get() + 1);
        let mut scratch = Vec::new();
        let layout = codec::parse_layout(&enc.block, &mut scratch);
        debug_assert!(layout.is_some(), "a cold block's layout does not parse");
        let parsed = Arc::new(Parsed::for_entry(
            layout?,
            enc,
            self.width as u32,
            is_newest,
        ));
        debug_assert_eq!(
            parsed.before(enc.live.end as usize),
            Some(e.rows),
            "parsed block row count disagrees with entry"
        );
        self.with_caches(|c| {
            c.layouts
                .insert(key, parsed.clone(), parsed.bytes(), LAYOUT_BYTES);
        });
        Some(parsed)
    }

    fn parsed_open(&self, open: &Open) -> Option<Arc<Parsed>> {
        let key = Key {
            id: open.id,
            version: open.version,
        };
        if let Some(p) = self.with_caches(|c| c.layouts.get(key)) {
            return Some(p);
        }
        let layout = open.b.peek_layout();
        debug_assert!(layout.is_some(), "the open block's layout does not parse");
        let parsed = Arc::new(Parsed::for_open(layout?, open));
        debug_assert_eq!(
            parsed.layout.before.last().copied().unwrap_or(0),
            open.rows,
            "parsed open row count disagrees with open entry"
        );
        self.with_caches(|c| {
            c.layouts.purge(open.id);
            c.layouts
                .insert(key, parsed.clone(), parsed.bytes(), LAYOUT_BYTES);
        });
        Some(parsed)
    }

    fn parsed(&self, block: usize) -> Option<Arc<Parsed>> {
        if block < self.blocks.len() {
            self.parsed_entry_idx(block)
        } else {
            self.parsed_open(self.open.as_ref()?)
        }
    }

    /// Block `block` decoded, from the cache or kept there (`keep`) if it
    /// fits its budget. Bulk readers do not keep what they decode.
    fn decoded(&self, block: usize) -> Option<Arc<Decoded>> {
        self.decoded_keep(block, true)
    }

    fn decoded_keep(&self, block: usize, keep: bool) -> Option<Arc<Decoded>> {
        let (key, is_open) = if block < self.blocks.len() {
            let e = &self.blocks[block];
            let _ = e.as_encoded()?;
            (
                Key {
                    id: e.id,
                    version: 0,
                },
                false,
            )
        } else {
            let o = self.open.as_ref()?;
            (
                Key {
                    id: o.id,
                    version: o.version,
                },
                true,
            )
        };
        if let Some(d) = self.with_caches(|c| c.decoded.get(key)) {
            return Some(d);
        }
        #[cfg(any(test, feature = "fuzzing"))]
        self.blocks_decoded.set(self.blocks_decoded.get() + 1);
        let decoded = if is_open {
            let o = self.open.as_ref()?;
            let peek = self.peek_open(o);
            codec::decode_block_with(&peek.block, &peek.links)
        } else {
            let enc = self.blocks[block].as_encoded()?;
            codec::decode_block_with(&enc.block, &enc.links)
        };
        debug_assert!(decoded.is_some(), "a cold block does not decode");
        let decoded = Arc::new(decoded?);
        if keep {
            let bytes = decoded.retained_bytes();
            self.with_caches(|c| {
                if key.version != 0 {
                    c.decoded.purge(key.id);
                }
                c.decoded.insert(key, decoded.clone(), bytes, CACHE_BYTES);
            });
        }
        Some(decoded)
    }

    fn peek_open(&self, open: &Open) -> Arc<OpenPeek> {
        if let Some(peek) = self.with_caches(|c| {
            c.peek
                .as_ref()
                .filter(|p| p.0 == open.version)
                .map(|p| p.1.clone())
        }) {
            return peek;
        }
        let peek = Arc::new(OpenPeek {
            block: open.b.peek_all(),
            links: open.b.links().iter().cloned().map(Some).collect(),
        });
        self.with_caches(|c| {
            c.peek = Some((open.version, peek.clone()));
        });
        peek
    }

    /// The sealed blocks' end, where the open block starts.
    fn sealed_end(&self) -> u64 {
        self.blocks.back().map_or(self.base, Entry::end)
    }

    /// The block holding `id`: index (`blocks.len()` for `open`), `start`, and `end`.
    fn block_of(&self, id: u64) -> Option<(usize, u64, u64)> {
        if id < self.base || id >= self.end {
            return None;
        }
        if id >= self.sealed_end() {
            let open = self.open.as_ref()?;
            return Some((self.blocks.len(), open.start, open.start + open.rows));
        }
        let i = self.blocks.partition_point(|e| e.end() <= id);
        let e = self.blocks.get(i)?;
        Some((i, e.start, e.end()))
    }

    /// Locate `id` inside an encoded block (returns `None` for raw blocks).
    fn locate_encoded(&self, id: u64) -> Option<(At, Arc<Parsed>)> {
        let (block, start, _end) = self.block_of(id)?;
        if block < self.blocks.len() && self.blocks[block].as_encoded().is_none() {
            return None;
        }
        let parsed = self.parsed(block)?;
        let off = id - start;
        let live_end = if block < self.blocks.len() {
            self.blocks[block].as_encoded()?.live.end as usize
        } else {
            self.open.as_ref()?.b.records()
        };
        let (rec, row) = parsed.locate(live_end, off)?;
        if rec >= live_end || row >= parsed.rows(rec as u32) {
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
            Some(e) => e.as_encoded().map_or(self.epoch, |enc| enc.epoch),
            None => self.open.as_ref().map_or(self.epoch, |o| o.epoch),
        }
    }

    fn block_width(&self, block: usize) -> u32 {
        match self.blocks.get(block) {
            Some(e) => e
                .as_encoded()
                .map_or(self.width as u32, |enc| enc.block.width() as u32),
            None => self
                .open
                .as_ref()
                .map_or(self.width as u32, |o| o.b.width() as u32),
        }
    }

    fn rec_chains_next(&self, block: usize, rec: u32, parsed: &Parsed) -> bool {
        let h_cont = parsed.cont(rec);
        match self.blocks.get(block).and_then(Entry::as_encoded) {
            Some(enc) => enc.rec_chains_next(rec, h_cont),
            None => h_cont,
        }
    }

    fn rec_cut(&self, block: usize, rec: u32) -> Option<RecCut> {
        self.blocks
            .get(block)
            .and_then(Entry::as_encoded)
            .and_then(|enc| enc.cut_of(rec))
    }

    fn is_irregular_at(&self, block: usize, rec: u32) -> bool {
        match self.blocks.get(block) {
            Some(e) => e.as_encoded().is_some_and(|enc| enc.is_irregular(rec)),
            None => self.open.as_ref().is_some_and(|o| {
                if o.irregular.binary_search(&rec).is_ok() {
                    return true;
                }
                self.line_open && rec + 1 == o.b.records() as u32 && o.b.irregular()
            }),
        }
    }

    fn is_last_record_of_store(&self, block: usize, rec: u32) -> bool {
        if let Some(open) = self.open.as_ref() {
            block == self.blocks.len() && rec + 1 == open.b.records() as u32
        } else if let Some(bi) = self.blocks.len().checked_sub(1) {
            block == bi
                && self.blocks[bi]
                    .as_encoded()
                    .is_some_and(|enc| rec + 1 == enc.live.end)
        } else {
            false
        }
    }

    /// Find the first live segment. A line's last record owns all its rows,
    /// so consecutive blocks with the same start hold only continuations
    /// until the block that owns the rows.
    fn line_start(&self, end_block: usize, end_rec: u32) -> Option<(usize, u32)> {
        let (mut b, mut rec) = (end_block, end_rec);
        loop {
            let parsed = self.parsed(b)?;
            let live_start = match self.blocks.get(b) {
                Some(e) => e.as_encoded()?.live.start,
                None => 0,
            };
            while rec > live_start && self.rec_chains_next(b, rec - 1, &parsed) {
                rec -= 1;
            }
            if rec > live_start || b == 0 {
                return Some((b, rec));
            }
            // Skip the zero-row blocks. The preceding nonempty block may
            // also hold the first segment after its last complete line.
            let start = match self.blocks.get(b) {
                Some(e) => e.start,
                None => self.open.as_ref()?.start,
            };
            let first = self.blocks.partition_point(|e| e.start < start);
            if first < b {
                b = first;
                rec = self.blocks[b].as_encoded()?.live.start;
                if b == 0 {
                    return Some((b, rec));
                }
            }
            let prev = b - 1;
            let Some(prev_enc) = self.blocks[prev].as_encoded() else {
                return Some((b, rec));
            };
            if prev_enc.live.is_empty() {
                return Some((b, rec));
            }
            let prev_rec = prev_enc.live.end - 1;
            let prev_parsed = self.parsed(prev)?;
            if !self.rec_chains_next(prev, prev_rec, &prev_parsed) {
                return Some((b, rec));
            }
            b = prev;
            rec = prev_rec;
        }
    }

    /// Build the [`Shape`], segment offsets, active [`State`], and flags for
    /// the encoded line ending at `(end_block, end_rec)`.
    fn resolve_line(&self, end_block: usize, end_rec: u32) -> Option<ResolvedLine<'_>> {
        self.resolve_line_upto(end_block, end_rec, None)
    }

    /// For a row read, stop once the prefix determines every row through
    /// `last_row`. Whole-line queries and implicit states need the full shape.
    fn resolve_line_upto(
        &self,
        end_block: usize,
        end_rec: u32,
        last_row: Option<u64>,
    ) -> Option<ResolvedLine<'_>> {
        let (first_block, first_rec) = self.line_start(end_block, end_rec)?;
        let is_last_of_store = self.is_last_record_of_store(end_block, end_rec);
        let split_open = self
            .rec_cut(end_block, end_rec)
            .is_some_and(|c| c.split_after);
        let open = (is_last_of_store && self.line_open) || split_open;
        let irregular = self.is_irregular_at(end_block, end_rec);
        // Look up the stored state by reference or derive the implicit state so
        // read-only queries never clone `State::alive`.
        let stored_state = if end_block < self.blocks.len() {
            self.blocks[end_block]
                .as_encoded()
                .and_then(|enc| enc.state_of(end_rec))
        } else if let Some(o) = self.open.as_ref() {
            let first_rec_ends_open_line = first_block < self.blocks.len() && o.open_line.is_some();
            if first_rec_ends_open_line {
                o.open_line.as_deref().map(|ol| &ol.st)
            } else {
                o.state_of(end_rec)
            }
        } else {
            None
        };

        // A row boundary may inspect the next cell for a wide character.
        // A prefix strictly past the bound therefore agrees with the full
        // shape. The last row still needs the true line ending.
        let prefix = stored_state.and_then(|st| {
            let rows = last_row?.checked_add(1)?;
            (rows < st.k).then(|| {
                (
                    st,
                    st.h.saturating_add(rows.saturating_mul(self.width as u64)),
                )
            })
        });
        let w0 = self.block_width(first_block);
        let mut shape = Shape::new(w0);
        let mut segs = Vec::with_capacity(1);
        for b in first_block..=end_block {
            let parsed = self.parsed(b)?;
            let start = if b == first_block {
                first_rec
            } else if let Some(e) = self.blocks.get(b) {
                e.as_encoded()?.live.start
            } else {
                0
            };
            let end = if b == end_block {
                end_rec + 1
            } else {
                self.blocks[b].as_encoded()?.live.end
            };
            for r in start..end {
                let meta = parsed.meta(r)?;
                let entries = parsed.entries(r);
                let reflow_start = shape.d;
                let written_start = shape.written_len();
                if let Some(cut) = self.rec_cut(b, r) {
                    shape.push_record_cut(
                        meta,
                        entries,
                        cut.reflow,
                        cut.nonempty,
                        cut.keep_lead,
                        open || (b, r) != (end_block, end_rec),
                    );
                } else {
                    shape.push_record(meta, entries);
                }
                segs.push(Seg {
                    block: b,
                    rec: r,
                    epoch: self.block_epoch(b),
                    reflow_start,
                    reflow_end: shape.d,
                    written_start,
                    written_end: shape.written_len(),
                });
                if let Some((st, reach)) = prefix
                    && reach < shape.d
                    && (b, r) != (end_block, end_rec)
                {
                    return Some(ResolvedLine {
                        segs,
                        shape,
                        st: Cow::Borrowed(st),
                        open,
                        split_open,
                        irregular,
                    });
                }
            }
        }

        let block_written = if end_block < self.blocks.len() {
            self.blocks[end_block]
                .as_encoded()
                .is_some_and(|enc| enc.written)
        } else {
            true
        };

        let st = match stored_state {
            Some(st) => Cow::Borrowed(st),
            None if block_written && self.width as u32 == w0 => {
                let mut st = rewrap::written_state(&shape);
                if open {
                    st.k = shape.k0;
                }
                Cow::Owned(st)
            }
            None => Cow::Owned(rewrap::natural(&shape, 0, self.width as u32, false)),
        };

        // Sync `shape.lead_end` with whether this open line's last cold row
        // actually ends with a leading spacer at the active width.
        if is_last_of_store && self.line_open {
            if self.open_ends_lead {
                shape.mark_wide_end();
            } else {
                shape.clear_lead_end();
            }
        } else if split_open {
            let split_ends_lead = if let Some(cut) = self.rec_cut(end_block, end_rec)
                && cut.keep_lead
            {
                true
            } else if !st.written && st.k > 0 {
                let last_start = shape.boundary(st.h, st.k - 1, self.width as u32);
                shape.d.saturating_sub(last_start) == (self.width as u64).saturating_sub(1)
            } else {
                false
            };
            if split_ends_lead {
                shape.mark_wide_end();
            } else {
                shape.clear_lead_end();
            }
        } else {
            shape.clear_lead_end();
        }

        Some(ResolvedLine {
            segs,
            shape,
            st,
            open,
            split_open,
            irregular,
        })
    }

    /// Read written cells `[w_start, w_end)` across `segs`, applying each
    /// segment's partial-wrap epoch strip. Only blocks whose segment overlaps
    /// `w_start..w_end` are decoded.
    fn read_written_slice(
        &self,
        segs: &[Seg],
        w_start: u64,
        w_end: u64,
        keep_cache: bool,
    ) -> Vec<Cell> {
        if w_start >= w_end {
            return Vec::new();
        }
        let len = usize::try_from(w_end - w_start).unwrap_or(0);
        let mut out = Vec::with_capacity(len);
        let mut cursor = w_start;
        for seg in segs {
            if seg.written_end <= cursor {
                continue;
            }
            if seg.written_start >= w_end {
                break;
            }
            let seg_lo = (cursor - seg.written_start) as usize;
            let seg_hi = (min(w_end, seg.written_end) - seg.written_start) as usize;
            let strip = seg.epoch < self.epoch;
            if let Some(decoded) = self.decoded_keep(seg.block, keep_cache) {
                let cells = decoded.record(seg.rec as usize);
                let avail_hi = seg_hi.min(cells.len());
                if seg_lo < avail_hi {
                    if strip {
                        for cell in &cells[seg_lo..avail_hi] {
                            let mut c = cell.clone();
                            c.flags.remove(Flags::PARTIAL_WRAPLINE);
                            out.push(c);
                        }
                    } else {
                        out.extend_from_slice(&cells[seg_lo..avail_hi]);
                    }
                }
                let missing = seg_hi.saturating_sub(max(seg_lo, avail_hi));
                if missing > 0 {
                    out.resize_with(out.len() + missing, Cell::default);
                }
            } else {
                out.resize_with(out.len() + (seg_hi - seg_lo), Cell::default);
            }
            cursor = min(w_end, seg.written_end);
        }
        if cursor < w_end {
            let tail = usize::try_from(w_end - cursor).unwrap_or(0);
            out.resize_with(out.len() + tail, Cell::default);
        }
        out
    }

    /// Fill one row `row_idx` of `line` into `out` at the store's active width.
    fn fill_resolved_row(
        &self,
        line: &ResolvedLine<'_>,
        row_idx: u64,
        single_decoded: Option<&Decoded>,
        keep_cache: bool,
        out: &mut Row<Cell>,
    ) {
        let width = self.width;
        let w = width as u32;
        if row_idx >= line.st.k {
            out.refill(|r| r.resize_with(width, Cell::default));
            return;
        }
        let wraps = line.open || row_idx + 1 < line.st.k;

        // Irregular encoded lines (other than regular split prefixes) are
        // always at their written width (`w == w0`); slice their written cells
        // directly so stray layout flags never pass through `Shape::next`.
        if line.irregular && !line.split_open && line.st.written && w == line.shape.w0 {
            let start = line
                .st
                .h
                .saturating_add(row_idx.saturating_mul(u64::from(w)));
            let end = start.saturating_add(u64::from(w));
            if line.segs.len() == 1 {
                let seg = line.segs[0];
                let owned;
                let dec = match single_decoded {
                    Some(d) => Some(d),
                    None => {
                        owned = self.decoded_keep(seg.block, keep_cache);
                        owned.as_deref()
                    }
                };
                let strip = seg.epoch < self.epoch;
                let cells = dec.map_or(&[][..], |d| d.record(seg.rec as usize));
                let from = usize::try_from(start)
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
                    if wraps {
                        row[width - 1].flags.insert(Flags::WRAPLINE);
                    }
                });
                return;
            }
            let slice = self.read_written_slice(&line.segs, start, end, keep_cache);
            out.refill(|row| {
                row.extend_from_slice(&slice[..slice.len().min(width)]);
                row.resize_with(width, Cell::default);
                if wraps {
                    row[width - 1].flags.insert(Flags::WRAPLINE);
                }
            });
            return;
        }

        // Single-segment fast path: borrow the decoded record directly with
        // zero intermediate `Vec<Cell>`.
        if line.segs.len() == 1 {
            let seg = line.segs[0];
            let owned;
            let dec = match single_decoded {
                Some(d) => Some(d),
                None => {
                    owned = self.decoded_keep(seg.block, keep_cache);
                    owned.as_deref()
                }
            };
            let strip = if seg.epoch < self.epoch {
                Flags::PARTIAL_WRAPLINE
            } else {
                Flags::empty()
            };
            let cells = dec.map_or(&[][..], |d| d.record(seg.rec as usize));
            rewrap::materialize_row_into(
                &line.shape,
                cells,
                0,
                &line.st,
                w,
                line.open,
                strip,
                row_idx,
                out,
            );
            return;
        }

        // Multi-segment line: compute the exact written range needed for this
        // row and decode only the overlapping block(s).
        let (w_start, w_end) = if line.st.written && w == line.shape.w0 {
            let ws = line.shape.written_pos(line.st.h);
            let s = ws.saturating_add(row_idx.saturating_mul(u64::from(w)));
            (
                s,
                min(s.saturating_add(u64::from(w)), line.shape.written_len()),
            )
        } else {
            let pos = line.shape.boundary(line.st.h, row_idx, w);
            let end = if wraps {
                line.shape.next(pos, w)
            } else {
                pos.saturating_add(u64::from(w))
            };
            let ws = line.shape.written_pos(min(pos, line.shape.d));
            let we = line.shape.written_pos(min(end, line.shape.d));
            (ws, max(ws, we))
        };
        let slice = self.read_written_slice(&line.segs, w_start, w_end, keep_cache);
        rewrap::materialize_row_into(
            &line.shape,
            &slice,
            w_start,
            &line.st,
            w,
            line.open,
            Flags::empty(),
            row_idx,
            out,
        );
    }

    /// Fast single-record written-width row refill (identical to the pre-reflow
    /// direct slice copy when `enc.written && w == w0` and no state/cut/multi-rec).
    fn fill_written_fast(
        &self,
        at: At,
        parsed: &Parsed,
        decoded: Option<&Decoded>,
        out: &mut Row<Cell>,
    ) {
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

    /// True when `block` holds exclusively simple single-record lines at the
    /// active width (so `fill_written_fast` applies directly).
    fn is_fast_written_block(&self, block: usize) -> bool {
        if let Some(e) = self.blocks.get(block) {
            e.as_encoded().is_some_and(|enc| {
                enc.written
                    && enc.block.width() == self.width
                    && enc.states.is_empty()
                    && enc.cuts.is_empty()
            })
        } else if let Some(o) = self.open.as_ref() {
            o.b.width() == self.width && o.states.is_empty() && o.open_line.is_none()
        } else {
            false
        }
    }

    /// True when sealed encoded record `(block, rec)` is a natural closed
    /// single-record trivial line at `self.width` (no wide cells, leading
    /// spacers, stored state, cut, or irregularity), so `fill_written_fast`,
    /// `row_end`, and `row_occupied` apply directly even after column reflow.
    #[inline]
    fn is_fast_natural_trivial_rec(
        &self,
        enc: &EncodedEntry,
        block: usize,
        rec: u32,
        parsed: &Parsed,
    ) -> bool {
        let Some(meta) = parsed.meta(rec) else {
            return false;
        };
        meta.trivial
            && !meta.cont
            && !self.is_last_record_of_store(block, rec)
            && (enc.states.is_empty() || enc.state_of(rec).is_none())
            && (enc.cuts.is_empty() || enc.cut_of(rec).is_none())
            && (enc.irregular.is_empty() || !enc.is_irregular(rec))
            && (rec == enc.live.start || !enc.rec_chains_next(rec - 1, parsed.cont(rec - 1)))
    }

    /// Cold row `id`, rebuilt (blank if it is not a cold row).
    pub fn row(&self, id: u64) -> Row<Cell> {
        let mut out = Row::new(self.width);
        if let Some(row) = self.window.get(id) {
            out.clone_from(row);
            return out;
        }
        let Some((block, start, _end)) = self.block_of(id) else {
            return out;
        };
        if let Some(e) = self.blocks.get(block)
            && let BlockKind::Raw(raw) = &e.kind
        {
            if let Some(row) = raw.rows.get((id - start) as usize) {
                out.clone_from(row);
            }
            return out;
        }
        if let Some((at, parsed)) = self.locate_encoded(id) {
            let fast_written = self.is_fast_written_block(at.block)
                && (at.rec == 0 || !parsed.cont(at.rec - 1))
                && !self.is_last_record_of_store(at.block, at.rec);
            let fast_natural = !fast_written
                && self
                    .blocks
                    .get(at.block)
                    .and_then(Entry::as_encoded)
                    .is_some_and(|enc| {
                        self.is_fast_natural_trivial_rec(enc, at.block, at.rec, &parsed)
                    });
            if fast_written || fast_natural {
                let decoded = self.decoded(at.block);
                self.fill_written_fast(at, &parsed, decoded.as_deref(), &mut out);
                return out;
            }
            if let Some(line) = self.resolve_line_upto(at.block, at.rec, Some(at.row)) {
                self.fill_resolved_row(&line, at.row, None, true, &mut out);
            }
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

    // A record owns every row of its line, including rows in earlier blocks.
    // A cut before an irregular continuation is still a soft wrap.
    pub(in crate::grid) fn hard_breaks(&self, ids: Range<u64>) -> impl Iterator<Item = u64> + '_ {
        let mut end = ids.end;
        std::iter::from_fn(move || {
            while end > ids.start {
                let next = end;
                end -= 1;
                if let Some((at, parsed)) = self.locate_encoded(end) {
                    end -= at.row;
                    if at.row + 1 < parsed.rows(at.rec)
                        || next == self.end && self.line_open
                        || self
                            .rec_cut(at.block, at.rec)
                            .is_some_and(|cut| cut.split_after)
                    {
                        continue;
                    }
                } else if self.row_end(end).wraps {
                    continue;
                }
                return Some(next);
            }
            None
        })
    }

    // Count only the requested wraps. An irregular block can precede
    // arbitrarily many unrelated encoded lines.
    pub(in crate::grid) fn wrapped_cells(&self, ids: Range<u64>) -> usize {
        let width = self.width as u32;
        let mut cells = 0;
        let mut id = ids.start.max(self.base);
        while id < ids.end {
            let Some((at, parsed)) = self.locate_encoded(id) else {
                let Some((_, _, block_end)) = self.block_of(id) else {
                    break;
                };
                let end = ids.end.min(block_end);
                let _ = self.visit(id..end, false, |_, row| {
                    let last = row[Column(self.width - 1)].flags;
                    cells += (self.width
                        - usize::from(last.contains(Flags::LEADING_WIDE_CHAR_SPACER)))
                        as u64;
                    ControlFlow::<()>::Continue(())
                });
                id = end;
                continue;
            };
            let Some(line) = self.resolve_line(at.block, at.rec) else {
                break;
            };
            let count = (parsed.rows(at.rec) - at.row).min(ids.end - id);
            if line.irregular && !line.split_open && line.st.written && width == line.shape.w0 {
                // Stray wide flags do not move a written row boundary.
                let first = line.st.h + at.row * self.width as u64;
                let written = count * self.width as u64;
                let leads = line.shape.lead_runs();
                let before = |pos| {
                    let n = leads.partition_point(|run| run.written < pos);
                    leads[..n].last().map_or(0, |run| {
                        run.before + (pos - run.written).div_ceil(run.step).min(run.count)
                    })
                };
                cells += written - (before(first + written) - before(first));
            } else {
                let mut rows = line.shape.rows(line.st.h, width);
                rows.skip_rows(at.row);
                let first = rows.start;
                rows.skip_rows(count);
                cells += rows.start - first;
            }
            id += count;
        }
        cells as usize
    }

    /// How cold row `id` ends, from its layout record; only irregular lines
    /// are decoded.
    pub fn row_end(&self, id: u64) -> RowEnd {
        let Some((block, start, _end)) = self.block_of(id) else {
            return RowEnd::default();
        };
        if let Some(e) = self.blocks.get(block)
            && let BlockKind::Raw(raw) = &e.kind
        {
            return raw
                .rows
                .get((id - start) as usize)
                .map_or_else(RowEnd::default, |row| {
                    let flags = row[Column(self.width - 1)].flags;
                    RowEnd {
                        wraps: flags.contains(Flags::WRAPLINE),
                        leading_spacer: flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
                    }
                });
        }
        let Some((at, parsed)) = self.locate_encoded(id) else {
            return RowEnd::default();
        };
        if self.is_fast_written_block(at.block) && (at.rec == 0 || !parsed.cont(at.rec - 1)) {
            let width = self.width as u64;
            let last = !parsed.cont(at.rec) && at.row + 1 == parsed.rows(at.rec);
            if !last {
                let cell = (at.row + 1) * width - 1;
                return RowEnd {
                    wraps: true,
                    leading_spacer: parsed.kind_at(at.rec, cell) == K_LEAD,
                };
            }
            if !self.is_irregular_at(at.block, at.rec) {
                return RowEnd::default();
            }
            let row = self.row(id);
            let flags = row[Column(self.width - 1)].flags;
            return RowEnd {
                wraps: flags.contains(Flags::WRAPLINE),
                leading_spacer: flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
            };
        }
        if self
            .blocks
            .get(at.block)
            .and_then(Entry::as_encoded)
            .is_some_and(|enc| self.is_fast_natural_trivial_rec(enc, at.block, at.rec, &parsed))
        {
            return RowEnd {
                wraps: at.row + 1 < parsed.rows(at.rec),
                leading_spacer: false,
            };
        }
        let Some(line) = self.resolve_line_upto(at.block, at.rec, Some(at.row)) else {
            return RowEnd::default();
        };
        if line.irregular {
            let row = self.row(id);
            let flags = row[Column(self.width - 1)].flags;
            return RowEnd {
                wraps: flags.contains(Flags::WRAPLINE),
                leading_spacer: flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
            };
        }
        let wraps = line.open || at.row + 1 < line.st.k;
        if !wraps {
            return RowEnd::default();
        }
        let w = self.width as u32;
        if line.st.written && w == line.shape.w0 {
            let ws = line.shape.written_pos(line.st.h);
            let wpos = ws
                .saturating_add((at.row + 1).saturating_mul(u64::from(w)))
                .saturating_sub(1);
            let mut lead = false;
            for seg in &line.segs {
                if wpos >= seg.written_start && wpos < seg.written_end {
                    lead = self
                        .parsed(seg.block)
                        .is_some_and(|p| p.kind_at(seg.rec, wpos - seg.written_start) == K_LEAD);
                    break;
                }
            }
            return RowEnd {
                wraps: true,
                leading_spacer: lead,
            };
        }
        let pos = line.shape.boundary(line.st.h, at.row, w);
        let end = line.shape.next(pos, w);
        RowEnd {
            wraps: true,
            leading_spacer: end - pos < u64::from(w),
        }
    }

    /// The written end of cold row `id` ([`Row::occupied`]). A row that
    /// wraps ends with `WRAPLINE`, which is content.
    pub fn row_occupied(&self, id: u64) -> Column {
        let Some((block, start, _end)) = self.block_of(id) else {
            return Column(0);
        };
        if let Some(e) = self.blocks.get(block)
            && let BlockKind::Raw(raw) = &e.kind
        {
            return raw
                .rows
                .get((id - start) as usize)
                .map_or(Column(0), Row::occupied);
        }
        let Some((at, parsed)) = self.locate_encoded(id) else {
            return Column(0);
        };
        if self.is_fast_written_block(at.block) && (at.rec == 0 || !parsed.cont(at.rec - 1)) {
            if parsed.cont(at.rec) || at.row + 1 != parsed.rows(at.rec) {
                return Column(self.width);
            }
            let width = self.width as u64;
            let end = parsed.nonempty_end(at.rec);
            return Column(end.saturating_sub(at.row * width).min(width) as usize);
        }
        if self
            .blocks
            .get(at.block)
            .and_then(Entry::as_encoded)
            .is_some_and(|enc| self.is_fast_natural_trivial_rec(enc, at.block, at.rec, &parsed))
        {
            if at.row + 1 < parsed.rows(at.rec) {
                return Column(self.width);
            }
            let width = self.width as u64;
            let end = u64::from(parsed.meta(at.rec).map_or(0, RecMeta::nonempty));
            return Column(end.saturating_sub(at.row * width).min(width) as usize);
        }
        let Some(line) = self.resolve_line_upto(at.block, at.rec, Some(at.row)) else {
            return Column(0);
        };
        if line.irregular {
            return self.row(id).occupied();
        }
        if line.open || at.row + 1 < line.st.k {
            return Column(self.width);
        }
        let w = self.width as u32;
        let pos = line.shape.boundary(line.st.h, at.row, w);
        Column(line.shape.n.saturating_sub(pos).min(u64::from(w)) as usize)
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
            caches: &'a RefCell<Option<Box<ReadCaches>>>,
            row: Option<Box<Row<Cell>>>,
        }
        impl Drop for ScratchGuard<'_> {
            fn drop(&mut self) {
                if let Some(mut row) = self.row.take() {
                    row.clear_cells();
                    if let Ok(mut guard) = self.caches.try_borrow_mut() {
                        let c = guard.get_or_insert_with(|| Box::new(ReadCaches::new()));
                        c.scratch = Some(row);
                    }
                }
            }
        }
        let mut scratch = ScratchGuard {
            caches: &self.caches,
            row: None,
        };
        let mut next = if rev { ids.end } else { ids.start };
        while ids.contains(&if rev { next.wrapping_sub(1) } else { next }) {
            let id = if rev { next - 1 } else { next };
            let Some((block, first, stop)) = self.block_of(id) else {
                break;
            };
            let span = if rev {
                max(first, ids.start)..id + 1
            } else {
                id..min(stop, ids.end)
            };
            // Raw entries already hold materialized rows.
            if let Some(e) = self.blocks.get(block)
                && let BlockKind::Raw(raw) = &e.kind
            {
                if rev {
                    for row_id in span.clone().rev() {
                        if let Some(row) = raw.rows.get((row_id - first) as usize) {
                            f(row_id, row)?;
                        }
                    }
                    next = span.start;
                } else {
                    for row_id in span.clone() {
                        if let Some(row) = raw.rows.get((row_id - first) as usize) {
                            f(row_id, row)?;
                        }
                    }
                    next = span.end;
                }
                continue;
            }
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
                self.caches
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_deref_mut().and_then(|c| c.scratch.take()))
                    .unwrap_or_else(|| Box::new(Row::from_vec(Vec::with_capacity(self.width), 0)))
            });
            let Some(p) = self.parsed(block) else {
                // Fail closed: blank rows.
                for row_id in span.clone() {
                    scratch.refill(|row| row.resize_with(self.width, Cell::default));
                    f(row_id, scratch)?;
                }
                next = if rev { span.start } else { span.end };
                continue;
            };
            let partial = span.start > first || span.end < stop;
            let keep_block = keep || partial;
            // The last block owns the row, but older segments may hold all
            // its cells. Decoding the owner would evict those cached cells.
            let decoded = OnceCell::new();
            let decoded = || {
                decoded
                    .get_or_init(|| self.decoded_keep(block, keep_block))
                    .as_deref()
            };
            let fast_block = self.is_fast_written_block(block);
            let sealed_enc = self.blocks.get(block).and_then(Entry::as_encoded);
            let live_end = if let Some(enc) = sealed_enc {
                enc.live.end as usize
            } else {
                self.open.as_ref().map_or(0, |o| o.b.records())
            };
            // Cache the resolved line across consecutive rows of the same line.
            let mut cached_line: Option<(u32, ResolvedLine<'_>)> = None;
            let span_last = span.end - 1;
            let mut walk = |row_id: u64, scratch: &mut Row<Cell>| -> ControlFlow<B> {
                if let Some(row) = self.window.get(row_id) {
                    return f(row_id, row);
                }
                let off = row_id - first;
                let Some((rec, row_in_line)) = p.locate(live_end, off) else {
                    debug_assert!(false, "a cold row outside its block");
                    scratch.refill(|r| r.resize_with(self.width, Cell::default));
                    return f(row_id, scratch);
                };
                let rec_u32 = rec as u32;
                let use_fast = if fast_block {
                    (rec_u32 == 0 || !p.cont(rec_u32 - 1))
                        && !self.is_last_record_of_store(block, rec_u32)
                } else {
                    sealed_enc.is_some_and(|enc| {
                        self.is_fast_natural_trivial_rec(enc, block, rec_u32, &p)
                    })
                };
                if use_fast {
                    let at = At {
                        block,
                        rec: rec_u32,
                        row: row_in_line,
                    };
                    self.fill_written_fast(at, &p, decoded(), scratch);
                    return f(row_id, scratch);
                }
                let line = match &cached_line {
                    Some((r, _)) if *r == rec_u32 => &cached_line.as_ref().unwrap().1,
                    _ => {
                        // Include the newest requested row even on a reverse visit.
                        let upto = row_in_line + (span_last - row_id);
                        let Some(resolved) = self.resolve_line_upto(block, rec_u32, Some(upto))
                        else {
                            scratch.refill(|r| r.resize_with(self.width, Cell::default));
                            return f(row_id, scratch);
                        };
                        cached_line = Some((rec_u32, resolved));
                        &cached_line.as_ref().unwrap().1
                    }
                };
                let single_dec = if line.segs.len() == 1 && line.segs[0].block == block {
                    decoded()
                } else {
                    None
                };
                self.fill_resolved_row(line, row_in_line, single_dec, keep_block, scratch);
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
        // A pinned window gains a row on each eviction. Seal once it reads
        // the open block's own cells or needs its multi-record layout, so
        // later appends no longer invalidate that block's cached reads.
        let pinned = want.start <= self.base && !self.window.rows.is_empty() && end < hi;
        if pinned
            && self
                .open
                .as_deref()
                .is_some_and(|o| hi > o.own_start || (hi > o.start && o.b.records() > 1))
        {
            self.seal();
        }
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

    /// Strip `PARTIAL_WRAPLINE` from every cold row: encoded blocks written
    /// before now read without it, and materialized raw rows strip it in place.
    pub fn clear_partial_wraps(&mut self) {
        if self.is_empty() {
            return;
        }
        self.seal();
        self.epoch += 1;
        count!(self, epochs += 1);
        for e in &mut self.blocks {
            if let BlockKind::Raw(raw) = &mut e.kind {
                for row in &mut raw.rows {
                    for cell in row {
                        cell.flags.remove(Flags::PARTIAL_WRAPLINE);
                    }
                }
            }
        }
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
        self.base = self.end;
        self.line_open = false;
        self.open_ends_lead = false;
        self.carry = LineCarry::default();
        self.open_reflow_pos = None;
        self.window.clear();
        self.arena.clear();
        self.clear_caches();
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
        if total == self.rows() {
            self.clear();
            return total;
        }
        while n > 0 {
            // Find the oldest entry that owns at least one row. When all
            // sealed blocks hold prefix segments of a continuing open line in
            // `open`, head-trim the oldest prefix segment(s) in place without
            // sealing `open` so streaming a long open line at the line cap
            // keeps full blocks and stays O(1) per row.
            let owner = self.blocks.iter().position(|e| e.rows > 0);
            let bi = match owner {
                Some(bi) => bi,
                None => {
                    if !self.blocks.is_empty()
                        && self.open.as_deref().is_some_and(|o| o.open_line.is_some())
                        && self.trim_open_line_prefix(n)
                    {
                        break;
                    }
                    self.seal();
                    match self.blocks.iter().position(|e| e.rows > 0) {
                        Some(bi) => bi,
                        None => {
                            debug_assert!(false, "cold rows with no owning block");
                            self.base = self.end;
                            break;
                        }
                    }
                }
            };

            let single_open_raw = self.blocks.len() == 1 && self.open.is_none() && self.line_open;
            if let BlockKind::Raw(raw) = &mut self.blocks[bi].kind {
                debug_assert_eq!(bi, 0, "a raw block cannot follow zero-row prefix blocks");
                let avail = raw.rows.len() as u64;
                if n >= avail {
                    self.blocks.pop_front();
                    self.base += avail;
                    n -= avail;
                } else {
                    raw.rows.drain(..n as usize);
                    raw.last_irregular = is_last_line_irregular(&raw.rows, single_open_raw);
                    let e = &mut self.blocks[0];
                    e.start += n;
                    e.rows -= n;
                    self.base += n;
                    n = 0;
                    count!(self, head_trims += 1);
                }
                continue;
            }

            // Encoded block owning the oldest line.
            let Some(parsed) = self.parsed_entry_idx(bi) else {
                // Fail closed: drop the block and any prefix blocks whole.
                for _ in 0..bi {
                    if let Some(p) = self.blocks.pop_front() {
                        self.forget(p.id);
                    }
                }
                let e = self.blocks.pop_front().unwrap();
                let left = e.rows;
                self.base = e.end();
                n = n.saturating_sub(left);
                self.forget(e.id);
                continue;
            };
            let enc_live = self.blocks[bi].as_encoded().unwrap().live.clone();
            // The first live record in `bi` with `rows > 0` ends the oldest line.
            let Some(end_rec) = (enc_live.start..enc_live.end).find(|&r| parsed.rows(r) > 0) else {
                debug_assert!(false, "owning block with no live line");
                self.base = self.end;
                break;
            };
            let line_rows = parsed.rows(end_rec);

            if n >= line_rows {
                // Evict all whole lines in `bi` that fit in `n` in one batch
                // using the already-parsed layout (at most one layout purge per
                // block instead of one per evicted record).
                let mut last_evicted = end_rec;
                let mut evicted_rows = line_rows;
                while last_evicted + 1 < enc_live.end {
                    let Some(next_end) =
                        (last_evicted + 1..enc_live.end).find(|&r| parsed.rows(r) > 0)
                    else {
                        break;
                    };
                    let r_rows = parsed.rows(next_end);
                    if evicted_rows + r_rows > n {
                        break;
                    }
                    last_evicted = next_end;
                    evicted_rows += r_rows;
                }
                // Evict any zero-row prefix blocks `0..bi` belonging to the
                // oldest evicted line.
                for _ in 0..bi {
                    if let Some(p) = self.blocks.pop_front() {
                        let links = p
                            .as_encoded()
                            .map_or(0, |enc| enc.links.iter().flatten().count() as u64);
                        count!(self, links_dropped += links);
                        self.forget(p.id);
                    }
                }
                let e = self.blocks.front_mut().unwrap();
                let eid = e.id;
                let enc = e.as_encoded_mut().unwrap();
                let drop_whole = last_evicted + 1 == enc.live.end;
                if drop_whole {
                    let links = enc.links.iter().flatten().count() as u64;
                    count!(self, links_dropped += links);
                    self.base += evicted_rows;
                    n -= evicted_rows;
                    self.blocks.pop_front();
                    self.forget(eid);
                    if self.blocks.is_empty() {
                        self.open_reflow_pos = None;
                    }
                } else {
                    let mut dropped = false;
                    for r in enc.live.start..=last_evicted {
                        let d = enc.release(r, true);
                        count!(self, links_dropped += u64::from(d));
                        dropped |= d;
                    }
                    enc.live.start = last_evicted + 1;
                    while enc.irregular.front().is_some_and(|&r| r <= last_evicted) {
                        enc.irregular.pop_front();
                    }
                    enc.states.retain(|&(r, _)| r > last_evicted);
                    enc.cuts.retain(|&(r, _)| r > last_evicted);
                    enc.version += 1;
                    let key = Key {
                        id: eid,
                        version: enc.version,
                    };
                    e.start += evicted_rows;
                    e.rows -= evicted_rows;
                    self.base += evicted_rows;
                    n -= evicted_rows;
                    self.purge_layout(eid);
                    // The lines left own the rows they did: keep the parse,
                    // offset past the evicted ones, so the next line feed at
                    // the cap does not parse the whole block again.
                    if let Some(trimmed) = parsed.trimmed(last_evicted + 1) {
                        let bytes = trimmed.bytes();
                        self.with_caches(|c| {
                            c.layouts
                                .insert(key, Arc::new(trimmed), bytes, LAYOUT_BYTES);
                        });
                    }
                    if dropped {
                        self.purge_decoded(eid);
                    }
                }
                continue;
            }

            // Head-trim `n < line_rows` rows from the oldest line. When the
            // oldest line spans multiple sealed blocks (`bi > 0`), trim its
            // leading prefix block(s) without walking every remaining segment
            // so streaming an endless line at the cap stays O(1) per row.
            if bi > 0 && self.trim_sealed_line_prefix(bi, end_rec, line_rows, n) {
                break;
            }
            self.open_reflow_pos = None;
            let Some(line) = self.resolve_line(bi, end_rec) else {
                self.base = self.end;
                break;
            };
            debug_assert_eq!(
                line.st.k,
                line_rows,
                "evict_front line.st.k {} != parsed line_rows {} (bi={bi} end_rec={end_rec} segs={:?} irregular={} open={} st={:?} shape_k0={} shape_d={})",
                line.st.k,
                line_rows,
                line.segs,
                line.irregular,
                line.open,
                line.st,
                line.shape.k0,
                line.shape.d
            );
            let width = self.width as u32;
            let raw_written_irregular =
                line.irregular && !line.split_open && line.st.written && width == line.shape.w0;
            let mut new_st = if raw_written_irregular {
                // Irregular encoded lines stay at written width: advance `st.h`
                // in written cells directly without `Shape::next`.
                State {
                    h: line.st.h.saturating_add(n.saturating_mul(u64::from(width))),
                    k: line.st.k - n,
                    l: line.st.l,
                    written: true,
                    alive: SmallSet::new(),
                }
            } else {
                rewrap::trim_front(&line.shape, &line.st, width, n)
            };

            // Compute the reflow position of the trim point for dropping dead
            // leading segments and pruning links.
            let trim_reflow = if raw_written_irregular {
                // Map written offset `new_st.h` to line-local reflow offset.
                let mut rpos = 0u64;
                for seg in &line.segs {
                    if new_st.h >= seg.written_end {
                        rpos = seg.reflow_end;
                    } else if new_st.h > seg.written_start {
                        if let Some(p) = self.parsed(seg.block) {
                            rpos = seg.reflow_start
                                + p.reflow_at_written(seg.rec, new_st.h - seg.written_start);
                        }
                        break;
                    } else {
                        break;
                    }
                }
                rpos
            } else {
                new_st.h
            };

            // Drop any leading segments whose cells are now wholly evicted.
            let line_shape_d = line.shape.d;
            let line_open = line.open;
            let line_lead_end = line.shape.lead_end();
            let line_segs = line.segs;
            drop(line.st);
            count!(self, head_trims += 1);

            let mut dropped_segs = 0usize;
            let mut dropped_reflow = 0u64;
            let mut dropped_written = 0u64;
            while dropped_segs + 1 < line_segs.len() {
                let seg = line_segs[dropped_segs];
                let dead = if raw_written_irregular {
                    seg.written_end <= new_st.h
                } else {
                    seg.reflow_end <= new_st.h
                };
                if !dead {
                    break;
                }
                dropped_reflow = seg.reflow_end;
                dropped_written = seg.written_end;
                dropped_segs += 1;
            }

            // Apply the dropped segments from the front of `self.blocks`.
            let mut blocks_popped = 0usize;
            for seg in &line_segs[..dropped_segs] {
                let b = seg.block - blocks_popped;
                let e = &mut self.blocks[b];
                let eid = e.id;
                let enc = e.as_encoded_mut().unwrap();
                debug_assert_eq!(enc.live.start, seg.rec);
                let d = enc.release(seg.rec, true);
                count!(self, links_dropped += u64::from(d));
                enc.live.start += 1;
                enc.cuts.retain(|&(r, _)| r >= enc.live.start);
                enc.states.retain(|&(r, _)| r >= enc.live.start);
                while enc.irregular.front().is_some_and(|&r| r < enc.live.start) {
                    enc.irregular.pop_front();
                }
                enc.version += 1;
                let empty = enc.live.is_empty();
                if empty {
                    self.blocks.pop_front();
                    blocks_popped += 1;
                    self.forget(eid);
                } else {
                    self.purge_layout(eid);
                    if d {
                        self.purge_decoded(eid);
                    }
                }
            }

            // Shift `new_st` for any dropped leading segments.
            if dropped_segs > 0 {
                if raw_written_irregular {
                    new_st.h -= dropped_written;
                } else {
                    new_st.h -= dropped_reflow;
                    if new_st.l != ALL {
                        new_st.l = new_st.l.saturating_sub(dropped_reflow);
                    }
                    new_st.alive.shift_down(dropped_reflow);
                }
            }

            // Prune dead links in the remaining segments of the trimmed line.
            let shifted_h = trim_reflow - dropped_reflow;
            let shifted_l = if raw_written_irregular { ALL } else { new_st.l };
            let shifted_cold_end = line_shape_d - dropped_reflow;
            let allow_lead_end = !line_open || line_lead_end;
            for seg in &line_segs[dropped_segs..] {
                let b = seg.block - blocks_popped;
                let eid = self.blocks[b].id;
                let enc = self.blocks[b].as_encoded_mut().unwrap();
                let d = enc.prune_links(
                    seg.rec,
                    seg.reflow_start - dropped_reflow,
                    shifted_h,
                    shifted_l,
                    new_st.written,
                    &new_st.alive,
                    shifted_cold_end,
                    allow_lead_end,
                );
                if d {
                    count!(self, links_dropped += 1);
                    self.purge_decoded(eid);
                }
            }

            let new_bi = bi - blocks_popped;
            let new_base = self.base + n;
            for prefix in self.blocks.range_mut(..new_bi) {
                prefix.start = new_base;
            }
            let owner = &mut self.blocks[new_bi];
            let owner_id = owner.id;
            owner.start = new_base;
            owner.rows -= n;
            let enc = owner.as_encoded_mut().unwrap();
            enc.set_state(end_rec, new_st);
            enc.version += 1;
            self.purge_layout(owner_id);
            self.base = new_base;
            n = 0;
        }
        if self.is_empty() {
            self.line_open = false;
            self.open_ends_lead = false;
            self.carry = LineCarry::default();
            self.open_reflow_pos = None;
        }
        self.trim_window();
        total
    }

    /// Head-trim `n < line_rows` rows from the leading sealed prefix segment(s)
    /// of a multi-block line owned by `(bi, end_rec)` (`bi > 0`) without
    /// walking segments past the trim point. Returns `false` if `n` reaches
    /// into block `bi` itself (or the owning state is implicit), letting the
    /// caller fall back to `resolve_line`.
    fn trim_sealed_line_prefix(&mut self, bi: usize, end_rec: u32, line_rows: u64, n: u64) -> bool {
        if bi == 0 || n == 0 || n >= line_rows {
            return false;
        }
        let Some(enc_bi) = self.blocks[bi].as_encoded() else {
            return false;
        };
        let Some(old_st) = enc_bi.state_of(end_rec).cloned() else {
            return false;
        };
        let Some(first_enc) = self.blocks.front().and_then(Entry::as_encoded) else {
            return false;
        };
        let w0 = first_enc.block.width() as u32;
        let width = self.width as u32;
        let split_open = enc_bi.cut_of(end_rec).is_some_and(|c| c.split_after);
        let irregular = enc_bi.is_irregular(end_rec);
        let raw_written_irregular = irregular && !split_open && old_st.written && width == w0;

        let mut prefix_shape = Shape::new(w0);
        let mut prefix_segs: Vec<Seg> = Vec::new();
        let mut reached: Option<u64> = None;

        'outer: for b in 0..bi {
            let Some(enc) = self.blocks[b].as_encoded() else {
                return false;
            };
            let live = enc.live.clone();
            let epoch = enc.epoch;
            let Some(parsed) = self.parsed_entry_idx(b) else {
                return false;
            };
            for r in live {
                let Some(meta) = parsed.meta(r) else {
                    return false;
                };
                let entries = parsed.entries(r);
                let reflow_start = prefix_shape.d;
                let written_start = prefix_shape.written_len();
                if let Some(cut) = self.rec_cut(b, r) {
                    prefix_shape.push_record_cut(
                        meta,
                        entries,
                        cut.reflow,
                        cut.nonempty,
                        cut.keep_lead,
                        true,
                    );
                } else {
                    prefix_shape.push_record(meta, entries);
                }
                prefix_segs.push(Seg {
                    block: b,
                    rec: r,
                    epoch,
                    reflow_start,
                    reflow_end: prefix_shape.d,
                    written_start,
                    written_end: prefix_shape.written_len(),
                });
                if raw_written_irregular {
                    let target = old_st.h.saturating_add(n.saturating_mul(u64::from(width)));
                    if prefix_shape.written_len() > target {
                        reached = Some(target);
                        break 'outer;
                    }
                } else {
                    let end_h = prefix_shape.boundary(old_st.h, n, width);
                    if end_h < prefix_shape.d {
                        reached = Some(end_h);
                        break 'outer;
                    }
                }
            }
        }

        let Some(new_h) = reached else {
            return false;
        };

        let mut new_st = if raw_written_irregular {
            State {
                h: new_h,
                k: old_st.k - n,
                l: old_st.l,
                written: true,
                alive: SmallSet::new(),
            }
        } else {
            let mut alive = old_st.alive;
            alive.retain_after(new_h);
            State {
                h: new_h,
                k: old_st.k - n,
                l: old_st.l,
                written: old_st.written,
                alive,
            }
        };
        count!(self, head_trims += 1);

        let trim_reflow = if raw_written_irregular {
            let mut rpos = 0u64;
            for seg in &prefix_segs {
                if new_st.h >= seg.written_end {
                    rpos = seg.reflow_end;
                } else if new_st.h > seg.written_start {
                    if let Some(p) = self.parsed(seg.block) {
                        rpos = seg.reflow_start
                            + p.reflow_at_written(seg.rec, new_st.h - seg.written_start);
                    }
                    break;
                } else {
                    break;
                }
            }
            rpos
        } else {
            new_st.h
        };

        let mut dropped_segs = 0usize;
        let mut dropped_reflow = 0u64;
        let mut dropped_written = 0u64;
        while dropped_segs + 1 < prefix_segs.len() {
            let seg = prefix_segs[dropped_segs];
            let dead = if raw_written_irregular {
                seg.written_end <= new_st.h
            } else {
                seg.reflow_end <= new_st.h
            };
            if !dead {
                break;
            }
            dropped_reflow = seg.reflow_end;
            dropped_written = seg.written_end;
            dropped_segs += 1;
        }

        let mut blocks_popped = 0usize;
        for seg in &prefix_segs[..dropped_segs] {
            let b = seg.block - blocks_popped;
            let e = &mut self.blocks[b];
            let eid = e.id;
            let enc = e.as_encoded_mut().unwrap();
            debug_assert_eq!(enc.live.start, seg.rec);
            let d = enc.release(seg.rec, true);
            count!(self, links_dropped += u64::from(d));
            enc.live.start += 1;
            enc.cuts.retain(|&(r, _)| r >= enc.live.start);
            enc.states.retain(|&(r, _)| r >= enc.live.start);
            while enc.irregular.front().is_some_and(|&r| r < enc.live.start) {
                enc.irregular.pop_front();
            }
            enc.version += 1;
            if enc.live.is_empty() {
                self.blocks.pop_front();
                blocks_popped += 1;
                self.forget(eid);
            } else {
                self.purge_layout(eid);
                if d {
                    self.purge_decoded(eid);
                }
            }
        }

        if dropped_segs > 0 {
            if raw_written_irregular {
                new_st.h -= dropped_written;
            } else {
                new_st.h -= dropped_reflow;
                if new_st.l != ALL {
                    new_st.l = new_st.l.saturating_sub(dropped_reflow);
                }
                new_st.alive.shift_down(dropped_reflow);
            }
        }

        let shifted_h = trim_reflow - dropped_reflow;
        let shifted_l = if raw_written_irregular { ALL } else { new_st.l };
        for seg in &prefix_segs[dropped_segs..] {
            let b = seg.block - blocks_popped;
            let eid = self.blocks[b].id;
            let enc = self.blocks[b].as_encoded_mut().unwrap();
            if enc.uses.is_empty() {
                continue;
            }
            let d = enc.prune_links(
                seg.rec,
                seg.reflow_start - dropped_reflow,
                shifted_h,
                shifted_l,
                new_st.written,
                &new_st.alive,
                u64::MAX,
                false,
            );
            if d {
                count!(self, links_dropped += 1);
                self.purge_decoded(eid);
            }
        }

        let new_bi = bi - blocks_popped;
        let new_base = self.base + n;
        for prefix in self.blocks.range_mut(..new_bi) {
            prefix.start = new_base;
        }
        let blocks_len = self.blocks.len();
        let owner = &mut self.blocks[new_bi];
        let owner_id = owner.id;
        owner.start = new_base;
        owner.rows -= n;
        let enc = owner.as_encoded_mut().unwrap();
        let is_open_tail = self.line_open
            && self.open.is_none()
            && new_bi + 1 == blocks_len
            && end_rec + 1 == enc.live.end;
        enc.set_state(end_rec, new_st);
        enc.version += 1;
        self.purge_layout(owner_id);
        self.base = new_base;
        if is_open_tail && let Some(pos) = &mut self.open_reflow_pos {
            *pos = pos.saturating_sub(dropped_reflow);
        }
        true
    }

    /// Head-trim `n` rows from the oldest sealed prefix segment(s) of a
    /// continuing open line whose remaining segments live in `self.open`,
    /// without sealing `self.open`. Returns `false` if `n` reaches into
    /// `self.open` itself (so the caller seals and evicts normally).
    fn trim_open_line_prefix(&mut self, n: u64) -> bool {
        let Some(open) = self.open.as_deref() else {
            return false;
        };
        let Some(ol) = open.open_line.as_deref() else {
            return false;
        };
        if n == 0 || n >= ol.st.k {
            return false;
        }
        let Some(first_enc) = self.blocks.front().and_then(Entry::as_encoded) else {
            return false;
        };
        let w0 = first_enc.block.width() as u32;
        let width = self.width as u32;
        let irregular = open.b.irregular();
        let raw_written_irregular = irregular && ol.st.written && width == w0;
        let old_st = ol.st.clone();
        let old_reflow_pos = ol.reflow_pos;

        // Walk only the leading sealed segment(s) needed so the `n`-th row
        // boundary lies strictly before `prefix_shape.d` (guaranteeing no
        // wide character in any later segment can affect the `n` row steps).
        let mut prefix_shape = Shape::new(w0);
        let mut prefix_segs: Vec<Seg> = Vec::new();
        let mut reached: Option<u64> = None;

        'outer: for b in 0..self.blocks.len() {
            let Some(enc) = self.blocks[b].as_encoded() else {
                return false;
            };
            let live = enc.live.clone();
            let epoch = enc.epoch;
            let Some(parsed) = self.parsed_entry_idx(b) else {
                return false;
            };
            for r in live {
                let Some(meta) = parsed.meta(r) else {
                    return false;
                };
                let entries = parsed.entries(r);
                let reflow_start = prefix_shape.d;
                let written_start = prefix_shape.written_len();
                if let Some(cut) = self.rec_cut(b, r) {
                    prefix_shape.push_record_cut(
                        meta,
                        entries,
                        cut.reflow,
                        cut.nonempty,
                        cut.keep_lead,
                        true,
                    );
                } else {
                    prefix_shape.push_record(meta, entries);
                }
                prefix_segs.push(Seg {
                    block: b,
                    rec: r,
                    epoch,
                    reflow_start,
                    reflow_end: prefix_shape.d,
                    written_start,
                    written_end: prefix_shape.written_len(),
                });
                if raw_written_irregular {
                    let target = old_st.h.saturating_add(n.saturating_mul(u64::from(width)));
                    if prefix_shape.written_len() > target {
                        reached = Some(target);
                        break 'outer;
                    }
                } else {
                    let end_h = prefix_shape.boundary(old_st.h, n, width);
                    if end_h < prefix_shape.d {
                        reached = Some(end_h);
                        break 'outer;
                    }
                }
            }
        }

        let Some(new_h) = reached else {
            return false;
        };

        let mut new_st = if raw_written_irregular {
            State {
                h: new_h,
                k: old_st.k - n,
                l: old_st.l,
                written: true,
                alive: SmallSet::new(),
            }
        } else {
            let mut alive = old_st.alive;
            alive.retain_after(new_h);
            State {
                h: new_h,
                k: old_st.k - n,
                l: old_st.l,
                written: old_st.written,
                alive,
            }
        };
        count!(self, head_trims += 1);

        let trim_reflow = if raw_written_irregular {
            let mut rpos = 0u64;
            for seg in &prefix_segs {
                if new_st.h >= seg.written_end {
                    rpos = seg.reflow_end;
                } else if new_st.h > seg.written_start {
                    if let Some(p) = self.parsed(seg.block) {
                        rpos = seg.reflow_start
                            + p.reflow_at_written(seg.rec, new_st.h - seg.written_start);
                    }
                    break;
                } else {
                    break;
                }
            }
            rpos
        } else {
            new_st.h
        };

        let mut dropped_segs = 0usize;
        let mut dropped_reflow = 0u64;
        let mut dropped_written = 0u64;
        while dropped_segs + 1 < prefix_segs.len() {
            let seg = prefix_segs[dropped_segs];
            let dead = if raw_written_irregular {
                seg.written_end <= new_st.h
            } else {
                seg.reflow_end <= new_st.h
            };
            if !dead {
                break;
            }
            dropped_reflow = seg.reflow_end;
            dropped_written = seg.written_end;
            dropped_segs += 1;
        }

        let mut blocks_popped = 0usize;
        for seg in &prefix_segs[..dropped_segs] {
            let b = seg.block - blocks_popped;
            let e = &mut self.blocks[b];
            let eid = e.id;
            let enc = e.as_encoded_mut().unwrap();
            debug_assert_eq!(enc.live.start, seg.rec);
            let d = enc.release(seg.rec, true);
            count!(self, links_dropped += u64::from(d));
            enc.live.start += 1;
            enc.cuts.retain(|&(r, _)| r >= enc.live.start);
            enc.states.retain(|&(r, _)| r >= enc.live.start);
            while enc.irregular.front().is_some_and(|&r| r < enc.live.start) {
                enc.irregular.pop_front();
            }
            enc.version += 1;
            let empty = enc.live.is_empty();
            if empty {
                self.blocks.pop_front();
                blocks_popped += 1;
                self.forget(eid);
            } else {
                self.purge_layout(eid);
                if d {
                    self.purge_decoded(eid);
                }
            }
        }

        if dropped_segs > 0 {
            if raw_written_irregular {
                new_st.h -= dropped_written;
            } else {
                new_st.h -= dropped_reflow;
                if new_st.l != ALL {
                    new_st.l = new_st.l.saturating_sub(dropped_reflow);
                }
                new_st.alive.shift_down(dropped_reflow);
            }
        }
        let new_reflow_pos = old_reflow_pos.saturating_sub(dropped_reflow);

        // Prune links only in the surviving prefix segment(s) actually touched
        // by advancing `h` (segments starting at or past `shifted_h` are untouched).
        let shifted_h = trim_reflow - dropped_reflow;
        let shifted_l = if raw_written_irregular { ALL } else { new_st.l };
        let allow_lead_end = self.open_ends_lead;
        for seg in &prefix_segs[dropped_segs..] {
            let b = seg.block - blocks_popped;
            let eid = self.blocks[b].id;
            let enc = self.blocks[b].as_encoded_mut().unwrap();
            if enc.uses.is_empty() {
                continue;
            }
            let d = enc.prune_links(
                seg.rec,
                seg.reflow_start - dropped_reflow,
                shifted_h,
                shifted_l,
                new_st.written,
                &new_st.alive,
                new_reflow_pos,
                allow_lead_end,
            );
            if d {
                count!(self, links_dropped += 1);
                self.purge_decoded(eid);
            }
        }

        let new_base = self.base + n;
        for prefix in &mut self.blocks {
            prefix.start = new_base;
        }
        let open = self.open.as_deref_mut().unwrap();
        let open_id = open.id;
        open.start = new_base;
        open.rows -= n;
        open.version += 1;
        let ol = open.open_line.as_deref_mut().unwrap();
        ol.st = new_st;
        ol.reflow_pos = new_reflow_pos;
        self.purge_layout(open_id);
        self.base = new_base;
        true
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

    /// Take the newest `rows` cold rows out of the store (all of them at
    /// most) and return them, oldest first: whole lines from the newest end
    /// while they fit, then the last rows of the next one. That line is cut
    /// and becomes open in the hot ring; links used only by the moved rows
    /// leave the store immediately (design section 5.5, promoting rows).
    pub fn pop_back_rows(&mut self, rows: u64) -> Vec<Row<Cell>> {
        let mut want = min(rows, self.rows());
        if want == 0 {
            return Vec::new();
        }
        self.seal();
        self.open_reflow_pos = None;
        let mut chunks: Vec<Vec<Row<Cell>>> = Vec::new();

        while want > 0 {
            let Some(bi) = self.blocks.len().checked_sub(1) else {
                break;
            };
            if matches!(self.blocks[bi].kind, BlockKind::Raw(_)) {
                let (moved, take, became_empty, last_flags) = {
                    let e = &mut self.blocks[bi];
                    let BlockKind::Raw(raw) = &mut e.kind else {
                        unreachable!()
                    };
                    let avail = raw.rows.len() as u64;
                    let take = min(want, avail) as usize;
                    let split_at = raw.rows.len() - take;
                    let moved: Vec<Row<Cell>> = raw.rows.drain(split_at..).collect();
                    e.rows -= take as u64;
                    let became_empty = raw.rows.is_empty();
                    let last_flags = raw.rows.back().map(|r| r[Column(self.width - 1)].flags);
                    (moved, take, became_empty, last_flags)
                };
                count!(self, promote.rows += take as u64);
                self.end -= take as u64;
                want -= take as u64;
                if became_empty {
                    self.blocks.pop_back();
                    self.refresh_tail_open();
                } else if let Some(last) = last_flags {
                    self.line_open = last.contains(Flags::WRAPLINE);
                    self.open_ends_lead =
                        self.line_open && last.contains(Flags::LEADING_WIDE_CHAR_SPACER);
                    if let BlockKind::Raw(raw) = &mut self.blocks[bi].kind {
                        raw.last_irregular = is_last_line_irregular(&raw.rows, self.line_open);
                    }
                    if self.line_open {
                        count!(self, rows_cut += take as u64);
                    }
                }
                chunks.push(moved);
                continue;
            }

            let enc_end = self.blocks[bi].as_encoded().unwrap().live.end;
            let end_rec = enc_end - 1;
            let Some(line) = self.resolve_line(bi, end_rec) else {
                // Fail closed: pop the whole unreadable block.
                let e = self.blocks.pop_back().unwrap();
                let take = min(want, e.rows) as usize;
                self.end -= e.rows;
                want = want.saturating_sub(e.rows);
                self.forget(e.id);
                self.refresh_tail_open();
                chunks.push((0..take).map(|_| Row::new(self.width)).collect());
                continue;
            };
            let k = line.st.k;
            if want >= k {
                // Promote the entire newest line.
                let dec_before = self.blocks_decoded_count();
                let mut moved = Vec::with_capacity(k as usize);
                for r in 0..k {
                    let mut row = Row::new(self.width);
                    self.fill_resolved_row(&line, r, None, false, &mut row);
                    moved.push(row);
                }
                let dec_added = self.blocks_decoded_count() - dec_before;
                let line_segs = line.segs;
                drop(line.st);
                count!(self, promote.blocks += dec_added);
                count!(self, promote.rows += k);
                count!(self, records_promoted += line_segs.len() as u64);

                // Remove every segment of this line from the back of `blocks`.
                self.blocks[bi].rows -= k;
                for seg in line_segs.iter().rev() {
                    let e = &mut self.blocks[seg.block];
                    let eid = e.id;
                    let enc = e.as_encoded_mut().unwrap();
                    debug_assert_eq!(enc.live.end, seg.rec + 1);
                    enc.live.end -= 1;
                    let d = enc.release(seg.rec, false);
                    count!(self, links_dropped += u64::from(d));
                    if enc.irregular.back() == Some(&seg.rec) {
                        enc.irregular.pop_back();
                    }
                    enc.remove_state(seg.rec);
                    enc.remove_cut(seg.rec);
                    enc.version += 1;
                    let empty = enc.live.is_empty();
                    if empty {
                        self.blocks.pop_back();
                        self.forget(eid);
                    } else {
                        self.purge_layout(eid);
                        if d {
                            self.purge_decoded(eid);
                        }
                    }
                }
                self.end -= k;
                want -= k;
                self.refresh_tail_open();
                chunks.push(moved);
                continue;
            }

            // Cut the newest line: promote its last `want` rows (`keep_k..k`).
            let keep_k = k - want;
            let width = self.width as u32;
            let dec_before = self.blocks_decoded_count();
            let mut moved = Vec::with_capacity(want as usize);
            for r in keep_k..k {
                let mut row = Row::new(self.width);
                self.fill_resolved_row(&line, r, None, true, &mut row);
                moved.push(row);
            }
            let dec_added = self.blocks_decoded_count() - dec_before;

            let raw_written_irregular =
                line.irregular && !line.split_open && line.st.written && width == line.shape.w0;

            // Compute the new cold end (`new_e` in reflow coords, or written
            // coords for written-width lines, including erased continuation
            // rows after a leading spacer, where `shape` has cleared `lead_end`).
            let (new_e, new_written_end, new_ends_lead) =
                if raw_written_irregular || (line.st.written && width == line.shape.w0) {
                    let ws = if raw_written_irregular {
                        line.st.h
                    } else {
                        line.shape.written_pos(line.st.h)
                    };
                    let we = ws.saturating_add(keep_k.saturating_mul(u64::from(width)));
                    // Find which segment contains written cell `we - 1`.
                    let mut re = 0u64;
                    let mut ends_lead = false;
                    for seg in &line.segs {
                        if we >= seg.written_end {
                            re = seg.reflow_end;
                            if we == seg.written_end
                                && let Some(p) = self.parsed(seg.block)
                            {
                                ends_lead = p.ends_with_lead(seg.rec);
                            }
                        } else if we > seg.written_start {
                            if let Some(p) = self.parsed(seg.block) {
                                let local_w = we - seg.written_start;
                                re = seg.reflow_start + p.reflow_at_written(seg.rec, local_w);
                                ends_lead = p.kind_at(seg.rec, local_w - 1) == K_LEAD;
                            }
                            break;
                        } else {
                            break;
                        }
                    }
                    (re, we, ends_lead)
                } else {
                    let mut walk = line.shape.rows(line.st.h, width);
                    walk.skip_rows(keep_k);
                    let e = walk.start;
                    let ends_lead = e - walk.prev == u64::from(width) - 1;
                    let we = line.shape.written_pos(min(e, line.shape.d));
                    (e, we, ends_lead)
                };

            let mut new_alive = line.st.alive.clone();
            if new_ends_lead {
                new_alive.retain_le(new_e);
            } else {
                new_alive.retain_lt(new_e);
            }
            let new_l = if raw_written_irregular || new_e >= line.shape.d {
                ALL
            } else {
                min(line.st.l, new_e)
            };
            let new_st = State {
                h: line.st.h,
                k: keep_k,
                l: new_l,
                written: line.st.written,
                alive: new_alive,
            };

            // Determine which trailing segments are completely past `new_e`
            // and can be popped immediately.
            let mut keep_segs = line.segs.len();
            while keep_segs > 1 {
                let seg = line.segs[keep_segs - 1];
                let dead = if raw_written_irregular {
                    seg.written_start >= new_written_end
                } else {
                    seg.reflow_start >= new_e
                };
                if !dead {
                    break;
                }
                keep_segs -= 1;
            }

            // Compute `RecCut` for the new last segment BEFORE dropping
            // trailing segments or links.
            let last_seg = line.segs[keep_segs - 1];
            let cut_local_reflow = (new_e - last_seg.reflow_start) as u32;
            let seg_full_reflow = (last_seg.reflow_end - last_seg.reflow_start) as u32;
            let last_parsed = self.parsed(last_seg.block);
            let new_cut = if cut_local_reflow < seg_full_reflow {
                let keep_lead = new_ends_lead && (new_st.written || new_st.alive.contains(new_e));
                let cut_nonempty = if let Some(p) = last_parsed.as_deref()
                    && let Some(meta) = p.meta(last_seg.rec)
                {
                    if meta.nonempty() <= cut_local_reflow {
                        meta.nonempty()
                    } else if let Some(dec) = self.decoded_keep(last_seg.block, false) {
                        cut_nonempty_from_cells(
                            meta,
                            p.entries(last_seg.rec),
                            dec.record(last_seg.rec as usize),
                            cut_local_reflow,
                        )
                    } else {
                        cut_local_reflow
                    }
                } else {
                    cut_local_reflow
                };
                Some(RecCut {
                    reflow: cut_local_reflow,
                    nonempty: cut_nonempty,
                    keep_lead,
                    cont: true,
                    split_after: false,
                })
            } else {
                // `new_e` landed right on `last_seg`'s end: update any existing
                // `RecCut` or add one if `!cont` so readers know it continues.
                let existing = self.rec_cut(last_seg.block, last_seg.rec);
                let keep_lead = new_ends_lead && (new_st.written || new_st.alive.contains(new_e));
                if let Some(mut c) = existing {
                    c.keep_lead = keep_lead;
                    c.cont = true;
                    c.split_after = false;
                    Some(c)
                } else if last_parsed
                    .as_deref()
                    .is_some_and(|p| !p.cont(last_seg.rec))
                {
                    let nonempty = last_parsed
                        .as_deref()
                        .and_then(|p| p.meta(last_seg.rec))
                        .map_or(cut_local_reflow, RecMeta::nonempty);
                    Some(RecCut {
                        reflow: cut_local_reflow,
                        nonempty,
                        keep_lead,
                        cont: true,
                        split_after: false,
                    })
                } else {
                    None
                }
            };

            // Remove popped trailing segments from the back of `blocks`.
            let line_irregular = line.irregular;
            let line_segs = line.segs;
            drop(line.st);
            count!(self, promote.blocks += dec_added);
            count!(self, promote.rows += want);
            count!(self, rows_cut += want);
            self.blocks[bi].rows -= k;
            for seg in line_segs[keep_segs..].iter().rev() {
                let e = &mut self.blocks[seg.block];
                let eid = e.id;
                let enc = e.as_encoded_mut().unwrap();
                enc.live.end -= 1;
                let d = enc.release(seg.rec, false);
                count!(self, links_dropped += u64::from(d));
                if enc.irregular.back() == Some(&seg.rec) {
                    enc.irregular.pop_back();
                }
                enc.remove_state(seg.rec);
                enc.remove_cut(seg.rec);
                enc.version += 1;
                let empty = enc.live.is_empty();
                if empty {
                    self.blocks.pop_back();
                    self.forget(eid);
                } else {
                    self.purge_layout(eid);
                    if d {
                        self.purge_decoded(eid);
                    }
                }
            }

            // Update the new owning block `last_seg.block` and prune dead links.
            let prune_h = if raw_written_irregular {
                // Map written `st.h` to reflow offset.
                let mut rh = 0u64;
                for seg in &line_segs[..keep_segs] {
                    if new_st.h >= seg.written_end {
                        rh = seg.reflow_end;
                    } else if new_st.h > seg.written_start {
                        if let Some(p) = self.parsed(seg.block) {
                            rh = seg.reflow_start
                                + p.reflow_at_written(seg.rec, new_st.h - seg.written_start);
                        }
                        break;
                    } else {
                        break;
                    }
                }
                rh
            } else {
                new_st.h
            };
            for seg in &line_segs[..keep_segs] {
                let eid = self.blocks[seg.block].id;
                let enc = self.blocks[seg.block].as_encoded_mut().unwrap();
                let d = enc.prune_links(
                    seg.rec,
                    seg.reflow_start,
                    prune_h,
                    new_e,
                    new_st.written,
                    &new_st.alive,
                    new_e,
                    new_ends_lead,
                );
                if d {
                    count!(self, links_dropped += 1);
                    self.purge_decoded(eid);
                }
            }

            let owner = &mut self.blocks[last_seg.block];
            let owner_id = owner.id;
            owner.rows += keep_k;
            let enc = owner.as_encoded_mut().unwrap();
            enc.set_state(last_seg.rec, new_st);
            if let Some(cut) = new_cut {
                enc.set_cut(last_seg.rec, cut);
            }
            if line_irregular {
                enc.insert_irregular(last_seg.rec);
            }
            enc.version += 1;
            self.purge_layout(owner_id);

            self.end -= want;
            self.line_open = true;
            self.open_ends_lead = new_ends_lead;
            self.carry = LineCarry::new(line_irregular, new_ends_lead);
            chunks.push(moved);
            want = 0;
        }

        if self.is_empty() {
            self.base = self.end;
            self.line_open = false;
            self.open_ends_lead = false;
            self.carry = LineCarry::default();
        }
        self.trim_window();
        chunks.reverse();
        chunks.into_iter().flatten().collect()
    }

    /// Recompute `line_open`, `open_ends_lead` and `carry` from the current
    /// newest block after popping a whole line or block from the back.
    fn refresh_tail_open(&mut self) {
        self.line_open = false;
        self.open_ends_lead = false;
        self.carry = LineCarry::default();
        let Some(bi) = self.blocks.len().checked_sub(1) else {
            return;
        };
        match &self.blocks[bi].kind {
            BlockKind::Raw(raw) => {
                if let Some(last) = raw.rows.back() {
                    let f = last[Column(self.width - 1)].flags;
                    self.line_open = f.contains(Flags::WRAPLINE);
                    self.open_ends_lead =
                        self.line_open && f.contains(Flags::LEADING_WIDE_CHAR_SPACER);
                }
            }
            BlockKind::Encoded(enc) => {
                if enc.live.is_empty() {
                    return;
                }
                let last_rec = enc.live.end - 1;
                if let Some(mut cut) = enc.cut_of(last_rec)
                    && cut.split_after
                {
                    // Popping the line after an irregular split exposes the
                    // regular wrapping prefix again. Resolve while `line_open`
                    // is still false so `resolve_line` derives `lead_end` from
                    // the split metadata rather than the cleared `open_ends_lead`.
                    let ends_lead = if cut.keep_lead {
                        true
                    } else if let Some(line) = self.resolve_line(bi, last_rec) {
                        let w = self.width as u32;
                        if line.st.k > 0 {
                            let mut walk = line.shape.rows(line.st.h, w);
                            walk.skip_rows(line.st.k);
                            walk.start - walk.prev == u64::from(w) - 1
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    // The irregular tail that caused the split is now gone:
                    // restore this regular prefix to a plain open cut record.
                    let eid = self.blocks[bi].id;
                    let enc = self.blocks[bi].as_encoded_mut().unwrap();
                    cut.split_after = false;
                    cut.cont = true;
                    enc.set_cut(last_rec, cut);
                    if enc.irregular.back() == Some(&last_rec) {
                        enc.irregular.pop_back();
                    }
                    enc.version += 1;
                    self.purge_layout(eid);
                    self.line_open = true;
                    self.open_ends_lead = ends_lead;
                    self.carry = LineCarry::new(false, ends_lead);
                } else if let Some(parsed) = self.parsed_entry_idx(bi)
                    && enc.rec_chains_next(last_rec, parsed.cont(last_rec))
                {
                    self.line_open = true;
                    let ends_lead = parsed.ends_with_lead(last_rec);
                    self.open_ends_lead = ends_lead;
                    self.carry = LineCarry::new(enc.is_irregular(last_rec), ends_lead);
                }
            }
        }
    }

    /// Re-encode the last live record of a cut line that is still at its
    /// written width (`st.written && block.width == self.width`), keeping any
    /// earlier records of the line intact and continuing the line across them.
    fn regrow_written(&mut self) {
        debug_assert!(self.open.is_none(), "a cut line with an open block");
        self.open_reflow_pos = None;
        let Some(bi) = self.blocks.len().checked_sub(1) else {
            return;
        };
        let end_rec = self.blocks[bi].as_encoded().unwrap().live.end - 1;
        let Some(line) = self.resolve_line(bi, end_rec) else {
            return;
        };
        let width = self.width;
        let last_seg = *line.segs.last().unwrap();
        debug_assert_eq!(last_seg.block, bi);
        debug_assert_eq!(last_seg.rec, end_rec);

        // Determine how many rows belong to earlier records vs `end_rec`.
        let prev_segs = &line.segs[..line.segs.len() - 1];
        let total_k = line.st.k;
        let prev_rows = if prev_segs.is_empty() {
            0
        } else if line.irregular {
            last_seg.written_start.saturating_sub(line.st.h) / width as u64
        } else {
            line.shape.rows_to(
                line.st.h,
                max(last_seg.reflow_start, line.st.h),
                width as u32,
            )
        };
        let rec_live_rows = total_k.saturating_sub(prev_rows);

        // Materialize only the live rows of `end_rec` (at most one segment).
        let mut rows = Vec::with_capacity(rec_live_rows as usize);
        for r in prev_rows..total_k {
            let mut row = Row::new(width);
            self.fill_resolved_row(&line, r, None, false, &mut row);
            rows.push(row);
        }

        let prev_ends_lead = prev_segs.last().is_some_and(|prev_last| {
            self.parsed(prev_last.block)
                .is_some_and(|p| p.ends_with_lead(prev_last.rec))
        });

        let line_h = line.st.h;
        let line_irregular = line.irregular;
        let mut prev_segs = line.segs;
        prev_segs.pop();
        drop(line.st);

        // Remove `end_rec` from `blocks[bi]`.
        let e = &mut self.blocks[bi];
        let eid = e.id;
        e.rows -= total_k;
        let enc = e.as_encoded_mut().unwrap();
        enc.live.end -= 1;
        enc.release(end_rec, false);
        if enc.irregular.back() == Some(&end_rec) {
            enc.irregular.pop_back();
        }
        enc.remove_state(end_rec);
        enc.remove_cut(end_rec);
        enc.version += 1;
        let empty = enc.live.is_empty();
        if empty {
            self.blocks.pop_back();
            self.forget(eid);
        } else {
            self.purge_layout(eid);
            self.purge_decoded(eid);
        }

        self.end -= rec_live_rows;

        // If the line began in earlier records, restore ownership of `prev_rows`
        // (and any head trim `st.h` in those earlier records) on the new last
        // segment so `push_row` continues that exact line.
        if let Some(&prev_last) = prev_segs.last() {
            let prev_owner = &mut self.blocks[prev_last.block];
            let prev_id = prev_owner.id;
            prev_owner.rows += prev_rows;
            let prev_enc = prev_owner.as_encoded_mut().unwrap();
            let spans_blocks = prev_segs[0].block != prev_last.block;
            if spans_blocks || line_h > 0 || line_irregular {
                prev_enc.set_state(
                    prev_last.rec,
                    State {
                        h: line_h,
                        k: prev_rows,
                        l: ALL,
                        written: true,
                        alive: SmallSet::new(),
                    },
                );
            }
            if line_irregular {
                prev_enc.insert_irregular(prev_last.rec);
            }
            prev_enc.version += 1;
            self.purge_layout(prev_id);
            self.line_open = true;
            self.open_ends_lead = prev_ends_lead;
            self.carry = LineCarry::new(line_irregular, prev_ends_lead);
        } else {
            if self.is_empty() {
                self.base = self.end;
            }
            self.line_open = false;
            self.open_ends_lead = false;
            self.carry = LineCarry::default();
        }

        count!(self, regrown_rows += rows.len() as u64);
        for row in &rows {
            self.push_row(row.stored(), row.occ);
        }
    }

    #[inline]
    fn blocks_decoded_count(&self) -> u64 {
        #[cfg(any(test, feature = "fuzzing"))]
        {
            self.blocks_decoded.get()
        }
        #[cfg(not(any(test, feature = "fuzzing")))]
        {
            0
        }
    }

    // ------------------------------------------------------------ reflow

    /// Lazily recount every cold line for a column change from `self.width` to
    /// `to` (both at least 2). Rows with an id at or past `below` are below
    /// the anchor: [`Reflowed::offset`] is the change their rewrap makes to the
    /// display offset, and [`Reflowed::carry`] holds the open newest line's
    /// carry cells (fewer than `to`) to start the hot pass. Ids start again
    /// from [`ColdStore::base`].
    ///
    /// Ordinary regular cold lines read layout frames only: no cells are
    /// decoded and no rows are built for them. Only the open line's carry
    /// (decoding only the blocks it overlaps) and irregular runs (plus the
    /// line after each run) decode cells.
    pub fn reflow(&mut self, to: usize, below: u64) -> Reflowed {
        let ([offset, ..], carry, _) =
            self.reflow_anchors(to, [below, u64::MAX, u64::MAX, u64::MAX]);
        Reflowed { offset, carry }
    }

    // Recount the viewport, reader and command boundaries in one pass over the layout records.
    pub(crate) fn reflow_anchors(
        &mut self,
        to: usize,
        below: [u64; 4],
    ) -> ([i64; 4], Vec<Cell>, usize) {
        let to = to.clamp(1, codec::MAX_WIDTH);
        let from = self.width;
        if from == to {
            return Default::default();
        }
        self.seal();
        self.open_reflow_pos = None;
        self.window.clear();
        self.window.want = 0..0;
        self.arena.clear();
        self.blank.take();
        self.clear_caches();
        self.width = to;

        if self.blocks.is_empty() {
            self.end = self.base;
            self.line_open = false;
            self.open_ends_lead = false;
            self.carry = LineCarry::default();
            return Default::default();
        }

        debug_assert!(from >= 2 && to >= 2, "lazy reflow requires width >= 2");
        count!(self, reflows += 1);

        let from_u32 = from as u32;
        let to_u32 = to as u32;
        let base = self.base;
        let epoch = self.epoch;
        let was_open = self.line_open;
        let was_open_ends_lead = self.open_ends_lead;

        let mut old_blocks: Vec<Option<Entry>> =
            mem::take(&mut self.blocks).into_iter().map(Some).collect();
        let num_old = old_blocks.len();
        let mut new_blocks: VecDeque<Entry> = VecDeque::with_capacity(num_old);
        let mut offset = [0i64; 4];
        let mut column = 0;
        let mut out_carry: Vec<Cell> = Vec::new();
        let mut new_line_open = was_open;
        let mut new_open_ends_lead = was_open_ends_lead;
        let mut new_carry_meta = self.carry;

        let mut layout_scratch: Vec<u8> = Vec::new();
        let mut shape_scratch = Shape::new(from_u32);
        let mut fast_states: Vec<(u32, State)> = Vec::new();

        // Active emitter for contiguous kept encoded segments of one old block.
        struct ActiveBlock {
            old_bi: usize,
            live: Range<u32>,
            rows: u64,
            states: Vec<(u32, State)>,
            cuts: Vec<(u32, RecCut)>,
        }
        let mut active: Option<ActiveBlock> = None;

        // Segments of the continuing logical line currently being assembled
        // incrementally into `shape_scratch` (zero prior `Layout`s retained).
        let mut pending_segs: Vec<Seg> = Vec::new();
        let mut line_segs: Vec<Seg> = Vec::new();
        // Old blocks `< drop_before` have already been released.
        let mut drop_before = 0usize;
        // One-block decode cache for irregular runs so adjacent irregular lines
        // in the same block decode that block only once.
        let mut irreg_cache: Option<(usize, Decoded)> = None;

        // Current irregular run being collected.
        let mut irreg_rows: Vec<Row<Cell>> = Vec::new();
        let mut irreg_first_id: u64 = base;

        let mut old_row_cursor = base;
        let mut new_row_cursor = base;
        let mut next_id = self.next_id;
        #[cfg(any(test, feature = "fuzzing"))]
        let mut stats = Stats::default();
        #[cfg(any(test, feature = "fuzzing"))]
        let mut decoded_blocks_total = 0u64;

        // Helper: flush `active` encoded block slice into `new_blocks`.
        let flush_active = |active: &mut Option<ActiveBlock>,
                            old_blocks: &mut [Option<Entry>],
                            new_blocks: &mut VecDeque<Entry>,
                            new_row_cursor: &mut u64,
                            next_id: &mut u64| {
            let Some(act) = active.take() else {
                return;
            };
            let same_live = {
                let src = old_blocks[act.old_bi]
                    .as_ref()
                    .unwrap()
                    .as_encoded()
                    .unwrap();
                act.live == src.live
            };
            let (id, enc) = if same_live {
                let old_e = old_blocks[act.old_bi].take().unwrap();
                let id = old_e.id;
                let BlockKind::Encoded(mut owned) = old_e.kind else {
                    unreachable!()
                };
                owned.states = act.states;
                owned.cuts = act.cuts;
                owned.written = false;
                owned.version += 1;
                (id, owned)
            } else {
                let src = old_blocks[act.old_bi]
                    .as_ref()
                    .unwrap()
                    .as_encoded()
                    .unwrap();
                let id = *next_id;
                *next_id += 1;
                (
                    id,
                    Box::new(src.slice(act.live, act.states, act.cuts, false)),
                )
            };
            let start = *new_row_cursor;
            *new_row_cursor += act.rows;
            new_blocks.push_back(Entry {
                id,
                start,
                rows: act.rows,
                kind: BlockKind::Encoded(enc),
            });
        };

        let flush_irregular = |irreg_rows: &mut Vec<Row<Cell>>,
                               irreg_first_id: u64,
                               open: bool,
                               active: &mut Option<ActiveBlock>,
                               old_blocks: &mut [Option<Entry>],
                               new_blocks: &mut VecDeque<Entry>,
                               new_row_cursor: &mut u64,
                               next_id: &mut u64,
                               offset: &mut [i64; 4],
                               column: &mut usize,
                               out_carry: &mut Vec<Cell>,
                               new_line_open: &mut bool,
                               new_open_ends_lead: &mut bool,
                               new_carry_meta: &mut LineCarry| {
            if irreg_rows.is_empty() {
                return;
            }
            flush_active(active, old_blocks, new_blocks, new_row_cursor, next_id);
            let rows = mem::take(irreg_rows);
            let reader = below[1].checked_sub(irreg_first_id);
            let (out_rows, attribution, carry, join) =
                reference::reflow(rows, from, to, open, reader);
            if let Some(col) = join {
                *column = col;
                offset[1] += i64::from(to > from);
            }
            for (j, a) in attribution.into_iter().enumerate() {
                for (delta, anchor) in offset.iter_mut().zip(below) {
                    if irreg_first_id + j as u64 >= anchor {
                        *delta += i64::from(a);
                    }
                }
            }
            if open {
                *out_carry = carry;
            }
            if out_rows.is_empty() {
                if open {
                    *new_line_open = false;
                    *new_open_ends_lead = false;
                    *new_carry_meta = LineCarry::default();
                }
                return;
            }
            let deque: VecDeque<Row<Cell>> = out_rows.into();
            let count = deque.len() as u64;
            let tail_open = if open {
                let last_flags = deque.back().unwrap()[Column(to - 1)].flags;
                *new_line_open = last_flags.contains(Flags::WRAPLINE);
                *new_open_ends_lead =
                    *new_line_open && last_flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
                *new_line_open
            } else {
                false
            };
            let last_irregular = is_last_line_irregular(&deque, tail_open);
            if open {
                *new_carry_meta = LineCarry::new(last_irregular, *new_open_ends_lead);
            }
            let id = *next_id;
            *next_id += 1;
            let start = *new_row_cursor;
            *new_row_cursor += count;
            new_blocks.push_back(Entry {
                id,
                start,
                rows: count,
                kind: BlockKind::Raw(RawEntry {
                    rows: deque,
                    last_irregular,
                }),
            });
        };

        // Helper: commit kept segments of a regular line into `active` / `new_blocks`.
        let commit_segs = |segs: &[Seg],
                           new_k: u64,
                           store_state: Option<State>,
                           last_cut: Option<RecCut>,
                           old_blocks: &mut [Option<Entry>],
                           active: &mut Option<ActiveBlock>,
                           new_blocks: &mut VecDeque<Entry>,
                           new_row_cursor: &mut u64,
                           next_id: &mut u64| {
            let last_i = segs.len() - 1;
            for (i, seg) in segs.iter().enumerate() {
                let is_last = i == last_i;
                let extends = active
                    .as_ref()
                    .is_some_and(|a| a.old_bi == seg.block && a.live.end == seg.rec);
                if extends {
                    active.as_mut().unwrap().live.end = seg.rec + 1;
                } else {
                    flush_active(active, old_blocks, new_blocks, new_row_cursor, next_id);
                    *active = Some(ActiveBlock {
                        old_bi: seg.block,
                        live: seg.rec..seg.rec + 1,
                        rows: 0,
                        states: Vec::new(),
                        cuts: Vec::new(),
                    });
                }
                let act = active.as_mut().unwrap();
                // Preserve any existing `RecCut` on interior segments, or set
                // the updated `last_cut` on the last segment.
                if is_last {
                    if let Some(cut) = last_cut {
                        act.cuts.push((seg.rec, cut));
                    }
                    act.rows += new_k;
                    if let Some(st) = store_state.clone() {
                        act.states.push((seg.rec, st));
                    }
                } else if let Some(cut) = old_blocks[seg.block]
                    .as_ref()
                    .unwrap()
                    .as_encoded()
                    .and_then(|e| e.cut_of(seg.rec))
                {
                    act.cuts.push((seg.rec, cut));
                }
            }
        };

        for bi in 0..num_old {
            let is_last_block = bi + 1 == num_old;

            // Fast path for clean encoded blocks (zero Layout, zero Shape for
            // ordinary lines, zero cell decoding, and in-place Entry move).
            let fast_rows = if pending_segs.is_empty() && irreg_rows.is_empty() {
                let entry_ref = old_blocks[bi].as_ref().unwrap();
                if let Some(enc) = entry_ref.as_encoded()
                    && enc.irregular.is_empty()
                    && enc.states.is_empty()
                    && enc.cuts.is_empty()
                    && enc.uses.is_empty()
                    && !(is_last_block && was_open)
                    && below
                        .into_iter()
                        .all(|anchor| entry_ref.start >= anchor || entry_ref.end() <= anchor)
                {
                    codec::recount_layout_fast(
                        &enc.block,
                        enc.live.clone(),
                        from_u32,
                        to_u32,
                        enc.written,
                        &mut layout_scratch,
                        &mut shape_scratch,
                        &mut fast_states,
                    )
                    .ok()
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(new_rows) = fast_rows {
                flush_active(
                    &mut active,
                    &mut old_blocks,
                    &mut new_blocks,
                    &mut new_row_cursor,
                    &mut next_id,
                );
                let mut moved = old_blocks[bi].take().unwrap();
                for (delta, anchor) in offset.iter_mut().zip(below) {
                    if moved.start >= anchor {
                        *delta += new_rows as i64 - moved.rows as i64;
                    }
                }
                old_row_cursor = moved.end();
                moved.start = new_row_cursor;
                moved.rows = new_rows;
                new_row_cursor += new_rows;
                let enc = moved.as_encoded_mut().unwrap();
                enc.states = mem::take(&mut fast_states);
                enc.written = false;
                enc.version += 1;
                new_blocks.push_back(moved);
                while drop_before <= bi {
                    old_blocks[drop_before] = None;
                    drop_before += 1;
                }
                continue;
            }

            // Raw entry: already materialized rows from an earlier irregular run.
            if matches!(old_blocks[bi].as_ref().unwrap().kind, BlockKind::Raw(_)) {
                debug_assert!(pending_segs.is_empty(), "raw block inside an encoded line");
                let moved = old_blocks[bi].take().unwrap();
                let end = moved.end();
                let BlockKind::Raw(raw) = moved.kind else {
                    unreachable!()
                };
                if irreg_rows.is_empty() {
                    irreg_first_id = old_row_cursor;
                }
                irreg_rows.extend(raw.rows);
                old_row_cursor = end;
                if is_last_block {
                    // An irregular run at the cold/hot boundary can carry loop
                    // state into the first hot row even when col `w - 1` had
                    // no `WRAPLINE` (e.g. a stray `WRAPLINE` inside the row).
                    flush_irregular(
                        &mut irreg_rows,
                        irreg_first_id,
                        true,
                        &mut active,
                        &mut old_blocks,
                        &mut new_blocks,
                        &mut new_row_cursor,
                        &mut next_id,
                        &mut offset,
                        &mut column,
                        &mut out_carry,
                        &mut new_line_open,
                        &mut new_open_ends_lead,
                        &mut new_carry_meta,
                    );
                } else if !raw.last_irregular {
                    flush_irregular(
                        &mut irreg_rows,
                        irreg_first_id,
                        false,
                        &mut active,
                        &mut old_blocks,
                        &mut new_blocks,
                        &mut new_row_cursor,
                        &mut next_id,
                        &mut offset,
                        &mut column,
                        &mut out_carry,
                        &mut new_line_open,
                        &mut new_open_ends_lead,
                        &mut new_carry_meta,
                    );
                }
                let keep_from = active.as_ref().map_or(bi + 1, |a| a.old_bi);
                while drop_before < keep_from {
                    old_blocks[drop_before] = None;
                    drop_before += 1;
                }
                continue;
            }

            // General path for an encoded block: only this block's `Layout`
            // stays live while each record updates `shape_scratch` in place.
            let (live, parsed_ok) = {
                let enc = old_blocks[bi].as_ref().unwrap().as_encoded().unwrap();
                (
                    enc.live.clone(),
                    codec::parse_layout(&enc.block, &mut layout_scratch),
                )
            };
            debug_assert!(parsed_ok.is_some(), "a cold block's layout does not parse");
            let Some(layout) = parsed_ok else {
                // Fail closed: skip unreadable block.
                old_row_cursor = old_blocks[bi].as_ref().unwrap().end();
                pending_segs.clear();
                let keep_from = active.as_ref().map_or(bi + 1, |a| a.old_bi);
                while drop_before < keep_from {
                    old_blocks[drop_before] = None;
                    drop_before += 1;
                }
                continue;
            };

            for rec in live.clone() {
                let rm = &layout.recs[rec as usize];
                let entries = if rm.trivial {
                    &[][..]
                } else {
                    layout.map.get(rm.map.clone()).unwrap_or(&[])
                };
                let (chains, is_irregular, end_cut, seg_epoch, seg_w0) = {
                    let enc = old_blocks[bi].as_ref().unwrap().as_encoded().unwrap();
                    (
                        enc.rec_chains_next(rec, rm.cont),
                        enc.is_irregular(rec),
                        enc.cut_of(rec),
                        enc.epoch,
                        enc.block.width() as u32,
                    )
                };
                let is_very_last = is_last_block && rec + 1 == live.end;
                let continues = chains && !is_very_last;

                if pending_segs.is_empty() {
                    shape_scratch.clear(seg_w0);
                }
                let is_split_open = !continues && end_cut.is_some_and(|c| c.split_after);
                let is_open_newest = !continues && is_very_last && was_open;
                let is_open_line = is_open_newest || is_split_open;

                let reflow_start = shape_scratch.d;
                let written_start = shape_scratch.written_len();
                if let Some(cut) = end_cut {
                    shape_scratch.push_record_cut(
                        rm,
                        entries,
                        cut.reflow,
                        cut.nonempty,
                        cut.keep_lead,
                        continues || is_open_line,
                    );
                } else {
                    shape_scratch.push_record(rm, entries);
                }
                pending_segs.push(Seg {
                    block: bi,
                    rec,
                    epoch: seg_epoch,
                    reflow_start,
                    reflow_end: shape_scratch.d,
                    written_start,
                    written_end: shape_scratch.written_len(),
                });
                if continues {
                    continue;
                }

                // A logical line ends here at `(bi, rec)`.
                line_segs.clear();
                mem::swap(&mut line_segs, &mut pending_segs);
                let first_w0 = shape_scratch.w0;

                let old_st = {
                    let enc = old_blocks[bi].as_ref().unwrap().as_encoded().unwrap();
                    match enc.state_of(rec) {
                        Some(st) => st.clone(),
                        None if enc.written && from_u32 == first_w0 => {
                            let mut st = rewrap::written_state(&shape_scratch);
                            if is_open_line {
                                st.k = shape_scratch.k0;
                            }
                            st
                        }
                        None => rewrap::natural(&shape_scratch, 0, from_u32, false),
                    }
                };

                if is_open_newest {
                    if was_open_ends_lead {
                        shape_scratch.mark_wide_end();
                    } else {
                        shape_scratch.clear_lead_end();
                    }
                } else if is_split_open {
                    let split_ends_lead = if end_cut.is_some_and(|c| c.keep_lead) {
                        true
                    } else if !old_st.written && old_st.k > 0 {
                        let ls = shape_scratch.boundary(old_st.h, old_st.k - 1, from_u32);
                        shape_scratch.d.saturating_sub(ls) == u64::from(from_u32) - 1
                    } else {
                        false
                    };
                    if split_ends_lead {
                        shape_scratch.mark_wide_end();
                    } else {
                        shape_scratch.clear_lead_end();
                    }
                } else {
                    shape_scratch.clear_lead_end();
                }

                let old_k = old_st.k;
                let line_start = old_row_cursor;
                let line_end = line_start + old_k;
                old_row_cursor = line_end;
                let below_counts =
                    below.map(|anchor| line_end.saturating_sub(max(line_start, anchor)));

                // Case 1: irregular line or line immediately following an irregular run.
                if is_irregular || !irreg_rows.is_empty() {
                    if irreg_rows.is_empty() {
                        irreg_first_id = line_start;
                    }
                    // Decode only the blocks this line spans and materialize its
                    // rows at width `from`.
                    let mut line_cells: Vec<Cell> = Vec::new();
                    let single_written_slice = line_segs.len() == 1;
                    if single_written_slice {
                        let seg = line_segs[0];
                        let dec_hit = irreg_cache.as_ref().is_some_and(|(b, _)| *b == seg.block);
                        if !dec_hit {
                            let s_enc = old_blocks[seg.block]
                                .as_ref()
                                .unwrap()
                                .as_encoded()
                                .unwrap();
                            #[cfg(any(test, feature = "fuzzing"))]
                            {
                                decoded_blocks_total += 1;
                                stats.reflow_irregular.blocks += 1;
                            }
                            if let Some(d) = codec::decode_block_with(&s_enc.block, &s_enc.links) {
                                irreg_cache = Some((seg.block, d));
                            } else {
                                irreg_cache = None;
                            }
                        }
                    } else {
                        line_cells.reserve(shape_scratch.written_len() as usize);
                        for seg in &line_segs {
                            let dec_hit =
                                irreg_cache.as_ref().is_some_and(|(b, _)| *b == seg.block);
                            if !dec_hit {
                                let s_enc = old_blocks[seg.block]
                                    .as_ref()
                                    .unwrap()
                                    .as_encoded()
                                    .unwrap();
                                #[cfg(any(test, feature = "fuzzing"))]
                                {
                                    decoded_blocks_total += 1;
                                    stats.reflow_irregular.blocks += 1;
                                }
                                if let Some(d) =
                                    codec::decode_block_with(&s_enc.block, &s_enc.links)
                                {
                                    irreg_cache = Some((seg.block, d));
                                } else {
                                    irreg_cache = None;
                                }
                            }
                            let seg_len = (seg.written_end - seg.written_start) as usize;
                            let strip = seg.epoch < epoch;
                            if let Some((_, d)) = &irreg_cache {
                                let cells = d.record(seg.rec as usize);
                                let take = seg_len.min(cells.len());
                                if strip {
                                    for c in &cells[..take] {
                                        let mut c = c.clone();
                                        c.flags.remove(Flags::PARTIAL_WRAPLINE);
                                        line_cells.push(c);
                                    }
                                } else {
                                    line_cells.extend_from_slice(&cells[..take]);
                                }
                                if take < seg_len {
                                    line_cells.resize_with(
                                        line_cells.len() + (seg_len - take),
                                        Cell::default,
                                    );
                                }
                            } else {
                                line_cells.resize_with(line_cells.len() + seg_len, Cell::default);
                            }
                        }
                    }

                    let (written_slice, strip_flags) = if single_written_slice {
                        let seg = line_segs[0];
                        let s = if seg.epoch < epoch {
                            Flags::PARTIAL_WRAPLINE
                        } else {
                            Flags::empty()
                        };
                        let slice = irreg_cache
                            .as_ref()
                            .filter(|(b, _)| *b == seg.block)
                            .map_or(&[][..], |(_, d)| d.record(seg.rec as usize));
                        (slice, s)
                    } else {
                        (&line_cells[..], Flags::empty())
                    };

                    if is_irregular
                        && !is_split_open
                        && old_st.written
                        && from_u32 == shape_scratch.w0
                    {
                        for r in 0..old_k {
                            let start = old_st
                                .h
                                .saturating_add(r.saturating_mul(u64::from(from_u32)));
                            let from_i = usize::try_from(start)
                                .unwrap_or(usize::MAX)
                                .min(written_slice.len());
                            let to_i = from_i.saturating_add(from).min(written_slice.len());
                            let mut row = written_slice[from_i..to_i].to_vec();
                            row.resize_with(from, Cell::default);
                            if !strip_flags.is_empty() {
                                for c in &mut row {
                                    c.flags.remove(strip_flags);
                                }
                            }
                            if is_open_line || r + 1 < old_k {
                                row[from - 1].flags.insert(Flags::WRAPLINE);
                            }
                            irreg_rows.push(Row::from_vec(row, from));
                        }
                    } else {
                        rewrap::materialize(
                            &shape_scratch,
                            written_slice,
                            &old_st,
                            from_u32,
                            is_open_line,
                            strip_flags,
                            0,
                            old_k as u32,
                            &mut |row| irreg_rows.push(row),
                        );
                    }
                    #[cfg(any(test, feature = "fuzzing"))]
                    {
                        stats.reflow_irregular.rows += old_k;
                    }

                    if is_very_last {
                        flush_irregular(
                            &mut irreg_rows,
                            irreg_first_id,
                            true,
                            &mut active,
                            &mut old_blocks,
                            &mut new_blocks,
                            &mut new_row_cursor,
                            &mut next_id,
                            &mut offset,
                            &mut column,
                            &mut out_carry,
                            &mut new_line_open,
                            &mut new_open_ends_lead,
                            &mut new_carry_meta,
                        );
                    } else if !is_irregular && !is_split_open {
                        flush_irregular(
                            &mut irreg_rows,
                            irreg_first_id,
                            false,
                            &mut active,
                            &mut old_blocks,
                            &mut new_blocks,
                            &mut new_row_cursor,
                            &mut next_id,
                            &mut offset,
                            &mut column,
                            &mut out_carry,
                            &mut new_line_open,
                            &mut new_open_ends_lead,
                            &mut new_carry_meta,
                        );
                    }
                    continue;
                }

                let mut recount = |new_rows: u64| {
                    for (i, (delta, count)) in offset.iter_mut().zip(below_counts).enumerate() {
                        if count == 0 {
                            continue;
                        }
                        if count == old_k {
                            *delta += new_rows as i64 - old_k as i64;
                        } else if i == 1 {
                            // Follow the first cell, including its new column on a partially read line.
                            let pos = shape_scratch.boundary(old_st.h, old_k - count, from_u32);
                            let (start, first) = shape_scratch.row_of(old_st.h, pos, to_u32);
                            column = (pos - first) as usize;
                            *delta += new_rows.saturating_sub(start) as i64 - count as i64;
                        } else {
                            *delta += rewrap::offset_delta(
                                &shape_scratch,
                                &old_st,
                                from_u32,
                                to_u32,
                                is_open_newest,
                                count,
                            );
                        }
                    }
                };
                // Case 2: regular open newest line (step_open + carry).
                if is_open_newest {
                    let (next_st, carry) =
                        rewrap::step_open(&shape_scratch, &old_st, from_u32, to_u32);
                    recount(next_st.k + u64::from(to > from && !carry.is_empty()));

                    // Extract carry cells BEFORE pruning or dropping segments,
                    // decoding ONLY the blocks the carry actually overlaps.
                    // Keep the first overlapping block decoded too so multi-block
                    // carries still have `last_seg`'s decoded cells for exact
                    // `cut_nonempty_from_cells` with zero extra decodes.
                    let mut first_carry_decoded: Option<(usize, Decoded)> = None;
                    let mut cur_carry_decoded: Option<(usize, Decoded)> = None;
                    match &carry {
                        Carry::None => {}
                        Carry::Spacer => {
                            #[cfg(any(test, feature = "fuzzing"))]
                            {
                                stats.carries += 1;
                                stats.spacer_carries += 1;
                            }
                            out_carry = rewrap::carry_cells(
                                &shape_scratch,
                                &[],
                                0,
                                &Carry::Spacer,
                                to > from,
                                Flags::empty(),
                            );
                        }
                        Carry::Cells(range) => {
                            #[cfg(any(test, feature = "fuzzing"))]
                            {
                                stats.carries += 1;
                            }
                            let w_start = shape_scratch.written_pos(range.start);
                            let w_end = shape_scratch.written_pos(min(range.end, shape_scratch.d));
                            let mut slice = Vec::with_capacity(
                                usize::try_from(w_end.saturating_sub(w_start)).unwrap_or(0),
                            );
                            let mut cursor = w_start;
                            for seg in &line_segs {
                                if seg.written_end <= cursor {
                                    continue;
                                }
                                if seg.written_start >= w_end {
                                    break;
                                }
                                let dec_ref: Option<&Decoded> = if first_carry_decoded
                                    .as_ref()
                                    .is_some_and(|(b, _)| *b == seg.block)
                                {
                                    first_carry_decoded.as_ref().map(|(_, d)| d)
                                } else if cur_carry_decoded
                                    .as_ref()
                                    .is_some_and(|(b, _)| *b == seg.block)
                                {
                                    cur_carry_decoded.as_ref().map(|(_, d)| d)
                                } else {
                                    let s_enc = old_blocks[seg.block]
                                        .as_ref()
                                        .unwrap()
                                        .as_encoded()
                                        .unwrap();
                                    #[cfg(any(test, feature = "fuzzing"))]
                                    {
                                        decoded_blocks_total += 1;
                                        stats.reflow_carry.blocks += 1;
                                        stats.carry_overlap_blocks += 1;
                                    }
                                    let decoded =
                                        codec::decode_block_with(&s_enc.block, &s_enc.links);
                                    if first_carry_decoded.is_none() {
                                        first_carry_decoded = decoded.map(|d| (seg.block, d));
                                        first_carry_decoded.as_ref().map(|(_, d)| d)
                                    } else {
                                        cur_carry_decoded = decoded.map(|d| (seg.block, d));
                                        cur_carry_decoded.as_ref().map(|(_, d)| d)
                                    }
                                };
                                let seg_lo = (cursor - seg.written_start) as usize;
                                let seg_hi =
                                    (min(w_end, seg.written_end) - seg.written_start) as usize;
                                let strip = seg.epoch < epoch;
                                if let Some(d) = dec_ref {
                                    let cells = d.record(seg.rec as usize);
                                    let avail_hi = seg_hi.min(cells.len());
                                    if seg_lo < avail_hi {
                                        if strip {
                                            for c in &cells[seg_lo..avail_hi] {
                                                let mut c = c.clone();
                                                c.flags.remove(Flags::PARTIAL_WRAPLINE);
                                                slice.push(c);
                                            }
                                        } else {
                                            slice.extend_from_slice(&cells[seg_lo..avail_hi]);
                                        }
                                    }
                                    let missing = seg_hi.saturating_sub(max(seg_lo, avail_hi));
                                    if missing > 0 {
                                        slice.resize_with(slice.len() + missing, Cell::default);
                                    }
                                } else {
                                    slice.resize_with(
                                        slice.len() + (seg_hi - seg_lo),
                                        Cell::default,
                                    );
                                }
                                cursor = min(w_end, seg.written_end);
                            }
                            out_carry = rewrap::carry_cells(
                                &shape_scratch,
                                &slice,
                                w_start,
                                &carry,
                                to > from,
                                Flags::empty(),
                            );
                        }
                    }

                    if next_st.k == 0 {
                        // Widening carried all cold rows of the open line:
                        // drop all its segments and mark the cold store closed.
                        new_line_open = false;
                        new_open_ends_lead = false;
                        new_carry_meta = LineCarry::default();
                        continue;
                    }

                    // Determine the new cold end and whether it ends with a spacer.
                    let mut new_walk = shape_scratch.rows(next_st.h, to_u32);
                    new_walk.skip_rows(next_st.k);
                    let new_e = new_walk.start;
                    let ends_lead = new_e - new_walk.prev == u64::from(to_u32) - 1;
                    new_open_ends_lead = ends_lead;
                    new_carry_meta = LineCarry::new(false, ends_lead);

                    // Drop any trailing segments starting at or past `new_e`.
                    let mut keep_segs = line_segs.len();
                    while keep_segs > 1 && line_segs[keep_segs - 1].reflow_start >= new_e {
                        keep_segs -= 1;
                    }

                    // Compute updated `RecCut` for the new last segment if cut.
                    let last_si = keep_segs - 1;
                    let last_seg = line_segs[last_si];
                    let cut_local_reflow = (new_e - last_seg.reflow_start) as u32;
                    let seg_full_reflow = (last_seg.reflow_end - last_seg.reflow_start) as u32;
                    let keep_lead = ends_lead && next_st.alive.contains(new_e);
                    let last_cut = if cut_local_reflow < seg_full_reflow {
                        let cut_layout_storage = if last_seg.block == bi {
                            None
                        } else {
                            let s_enc = old_blocks[last_seg.block]
                                .as_ref()
                                .unwrap()
                                .as_encoded()
                                .unwrap();
                            codec::parse_layout(&s_enc.block, &mut layout_scratch)
                        };
                        let s_lay = if last_seg.block == bi {
                            Some(&layout)
                        } else {
                            cut_layout_storage.as_ref()
                        };
                        let cut_dec = first_carry_decoded
                            .as_ref()
                            .filter(|(b, _)| *b == last_seg.block)
                            .or_else(|| {
                                cur_carry_decoded
                                    .as_ref()
                                    .filter(|(b, _)| *b == last_seg.block)
                            });
                        let cut_nonempty = if let Some(s_lay) = s_lay {
                            let rm = &s_lay.recs[last_seg.rec as usize];
                            let entries = if rm.trivial {
                                &[][..]
                            } else {
                                s_lay.map.get(rm.map.clone()).unwrap_or(&[])
                            };
                            if rm.nonempty() <= cut_local_reflow {
                                rm.nonempty()
                            } else if let Some((_, d)) = cut_dec {
                                cut_nonempty_from_cells(
                                    rm,
                                    entries,
                                    d.record(last_seg.rec as usize),
                                    cut_local_reflow,
                                )
                            } else {
                                // `Carry::Cells` always overlaps `last_seg`, so
                                // this branch is unreachable for valid open
                                // lines; keep fail-closed fallback.
                                cut_local_reflow
                            }
                        } else {
                            cut_local_reflow
                        };
                        Some(RecCut {
                            reflow: cut_local_reflow,
                            nonempty: cut_nonempty,
                            keep_lead,
                            cont: true,
                            split_after: false,
                        })
                    } else if let Some(mut c) = old_blocks[last_seg.block]
                        .as_ref()
                        .unwrap()
                        .as_encoded()
                        .unwrap()
                        .cut_of(last_seg.rec)
                    {
                        c.keep_lead = keep_lead;
                        c.cont = true;
                        c.split_after = false;
                        Some(c)
                    } else {
                        None
                    };

                    // Prune dead links in kept segments of the open line in place.
                    let prune_l = min(next_st.l, new_e);
                    for seg in &line_segs[..keep_segs] {
                        let s_enc = old_blocks[seg.block]
                            .as_mut()
                            .unwrap()
                            .as_encoded_mut()
                            .unwrap();
                        if !s_enc.uses.is_empty() {
                            let d = s_enc.prune_links(
                                seg.rec,
                                seg.reflow_start,
                                next_st.h,
                                prune_l,
                                false,
                                &next_st.alive,
                                new_e,
                                ends_lead,
                            );
                            #[cfg(any(test, feature = "fuzzing"))]
                            {
                                stats.links_dropped += u64::from(d);
                            }
                            #[cfg(not(any(test, feature = "fuzzing")))]
                            let _ = d;
                        }
                    }

                    let new_k = next_st.k;
                    commit_segs(
                        &line_segs[..keep_segs],
                        new_k,
                        Some(next_st),
                        last_cut,
                        &mut old_blocks,
                        &mut active,
                        &mut new_blocks,
                        &mut new_row_cursor,
                        &mut next_id,
                    );
                    continue;
                }

                // Case 3: regular closed line (`step` from layout frames alone).
                let next_st = rewrap::step(&shape_scratch, &old_st, from_u32, to_u32);
                recount(next_st.k);

                // Prune dead links in any segment of this line in place (zero decodes).
                for seg in &line_segs {
                    let s_enc = old_blocks[seg.block]
                        .as_mut()
                        .unwrap()
                        .as_encoded_mut()
                        .unwrap();
                    if !s_enc.uses.is_empty() {
                        let d = s_enc.prune_links(
                            seg.rec,
                            seg.reflow_start,
                            next_st.h,
                            next_st.l,
                            false,
                            &next_st.alive,
                            shape_scratch.d,
                            false,
                        );
                        #[cfg(any(test, feature = "fuzzing"))]
                        {
                            stats.links_dropped += u64::from(d);
                        }
                        #[cfg(not(any(test, feature = "fuzzing")))]
                        let _ = d;
                    }
                }

                let spans_blocks =
                    line_segs.first().unwrap().block != line_segs.last().unwrap().block;
                let store_state =
                    if spans_blocks || !rewrap::is_natural(&shape_scratch, &next_st, to_u32) {
                        Some(next_st.clone())
                    } else {
                        None
                    };
                commit_segs(
                    &line_segs,
                    next_st.k,
                    store_state,
                    end_cut,
                    &mut old_blocks,
                    &mut active,
                    &mut new_blocks,
                    &mut new_row_cursor,
                    &mut next_id,
                );
            }

            if pending_segs.is_empty() {
                let keep_from = active.as_ref().map_or(bi + 1, |a| a.old_bi);
                while drop_before < keep_from {
                    old_blocks[drop_before] = None;
                    drop_before += 1;
                }
            }
        }

        // Flush any remaining active encoded block or trailing irregular run.
        flush_irregular(
            &mut irreg_rows,
            irreg_first_id,
            true,
            &mut active,
            &mut old_blocks,
            &mut new_blocks,
            &mut new_row_cursor,
            &mut next_id,
            &mut offset,
            &mut column,
            &mut out_carry,
            &mut new_line_open,
            &mut new_open_ends_lead,
            &mut new_carry_meta,
        );
        flush_active(
            &mut active,
            &mut old_blocks,
            &mut new_blocks,
            &mut new_row_cursor,
            &mut next_id,
        );

        self.blocks = new_blocks;
        self.end = new_row_cursor;
        self.next_id = next_id;
        if self.is_empty() {
            self.line_open = false;
            self.open_ends_lead = false;
            self.carry = LineCarry::default();
        } else {
            self.line_open = new_line_open;
            self.open_ends_lead = new_open_ends_lead;
            self.carry = new_carry_meta;
        }
        #[cfg(any(test, feature = "fuzzing"))]
        {
            self.stats.add(&stats);
            self.blocks_decoded
                .set(self.blocks_decoded.get() + decoded_blocks_total);
        }

        (offset, out_carry, column)
    }
}
