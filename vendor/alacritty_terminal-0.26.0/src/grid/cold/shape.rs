//! What a resize needs to know about a cold line, from its layout records
//! alone, and where its rows start at any width (design section 5.3).
//!
//! Positions are *reflow positions*: the line's written cells without the
//! leading spacers at written row ends. Whole-line positions and counts are
//! `u64`: one line can hold more than `u32::MAX` cells. Wide characters and
//! leading spacers are kept as runs, so a line of a billion plain cells, or
//! of one wide character repeated, costs a few words, and finding where its
//! rows start takes arithmetic per run rather than work per cell.

use std::cmp::{max, min};

use super::codec::{K_LEAD, K_WIDE, K_WIDE_LONE, RecMeta, tag_kind};

/// `WIDE_CHAR` cells at `start`, `start + stride`, ... (`count` of them),
/// in reflow positions. `stride` is 2 for wide characters with their
/// spacers, 1 for wide characters side by side (an irregular line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WideRun {
    pub start: u64,
    pub count: u64,
    pub stride: u64,
}

impl WideRun {
    /// The position of the run's last wide character.
    #[inline]
    pub fn last(&self) -> u64 {
        self.start + (self.count - 1) * self.stride
    }

    #[inline]
    fn contains(&self, pos: u64) -> bool {
        pos >= self.start && pos <= self.last() && (pos - self.start) % self.stride == 0
    }
}

/// Written leading spacers: `count` of them, the first at written position
/// `written`, each next one `step` written positions later. The spacer at
/// written position `W` that is the line's `i`th precedes the wide
/// character at reflow position `W - i`, so in reflow positions the run
/// starts at `x` and steps by `step - 1`. `before` counts the spacers in
/// earlier runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeadRun {
    pub written: u64,
    pub x: u64,
    pub step: u64,
    pub count: u64,
    pub before: u64,
}

impl LeadRun {
    #[inline]
    fn x_at(&self, i: u64) -> u64 {
        self.x + i * (self.step - 1)
    }

    #[inline]
    fn last_x(&self) -> u64 {
        self.x_at(self.count - 1)
    }

    #[inline]
    fn last_written(&self) -> u64 {
        self.written + (self.count - 1) * self.step
    }
}

/// A cold line's shape. Built from its records in order with
/// [`Shape::push_record`] (or [`shape_of`]); the runs are then sorted and
/// disjoint, which every walk relies on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shape {
    /// The width the line was written at.
    pub w0: u32,
    /// Rows at the written width.
    pub k0: u64,
    /// Stored cells in reflow positions; cells past them are default.
    pub d: u64,
    /// The reflow end of the last cell that is not `GridCell::is_empty`
    /// (0 when there is none).
    pub n: u64,
    /// Written cells: `d` plus the leading spacers.
    written: u64,
    wide: Vec<WideRun>,
    leads: Vec<LeadRun>,
    /// The stored cells end with a leading spacer and the line goes on past
    /// them, with a wide character at `d`: the first hot cell of an open
    /// line's cold part, or the first cell of the next record. `wide` then
    /// ends with `d`, and the next unit pushed, or a record that ends the
    /// line, takes it back.
    lead_end: bool,
}

/// The shape of a line whose records, in order, are `records`, with cell
/// maps in `map` (a block's [`super::codec::Layout`]).
pub fn shape_of(records: &[RecMeta], map: &[(u8, u32)], w0: u32) -> Shape {
    let mut shape = Shape::new(w0);
    for rec in records {
        shape.push_record(rec, map.get(rec.map.clone()).unwrap_or(&[]));
    }
    shape
}

impl Shape {
    pub fn new(w0: u32) -> Self {
        Self {
            w0,
            ..Self::default()
        }
    }

    /// Empty the shape for another line, keeping its allocations.
    pub fn clear(&mut self, w0: u32) {
        self.w0 = w0;
        self.k0 = 0;
        self.d = 0;
        self.n = 0;
        self.written = 0;
        self.wide.clear();
        self.leads.clear();
        self.lead_end = false;
    }

    pub fn wide_runs(&self) -> &[WideRun] {
        &self.wide
    }

    pub fn lead_runs(&self) -> &[LeadRun] {
        &self.leads
    }

    /// Written cells, leading spacers included.
    pub fn written_len(&self) -> u64 {
        self.written
    }

    /// Whether the stored cells end with a leading spacer that the line
    /// goes on past: the cold part of an open line, whose first hot cell
    /// was printed wide. [`Shape::is_wide`] counts a wide cell at `d`, so
    /// the cold part's last row ends where the written one did, before the
    /// spacer, whatever the hot row holds by now.
    pub fn lead_end(&self) -> bool {
        self.lead_end
    }

    /// Append the line's next record; `entries` are its cell-map entries.
    pub fn push_record(&mut self, rec: &RecMeta, entries: &[(u8, u32)]) {
        let start = self.d;
        let w0 = u64::from(self.w0.max(1));
        let before = self.written;
        if rec.trivial {
            self.push_units(super::codec::K_NARROW, u64::from(rec.cells));
        } else {
            for &(tag, count) in entries {
                self.push_units(tag_kind(tag), u64::from(count));
            }
        }
        debug_assert_eq!(
            self.written - before,
            u64::from(rec.cells),
            "a cell map that disagrees"
        );
        if self.lead_end && !rec.cont {
            // The line ends here: an erased continuation row follows the
            // spacer, or the line is irregular. No wide cell comes next.
            self.take_lead_end();
        }
        if rec.nonempty() > 0 {
            self.n = start + u64::from(rec.nonempty());
        }
        let cells = u64::from(rec.cells);
        let rows = if rec.cont {
            cells / w0
        } else {
            cells
                .div_ceil(w0)
                .max(1)
                .saturating_add(u64::from(rec.extra_rows))
        };
        self.k0 = self.k0.saturating_add(rows);
    }

    /// Append the line's next record, truncated to `reflow_limit` reflow cells
    /// (`<= rec.reflow()`). `nonempty` is the exact reflow end of the last
    /// non-empty cell within `0..reflow_limit`. When `keep_lead` is true, a
    /// `K_LEAD` unit sitting right at `reflow_limit` is kept too so its
    /// written position stays addressable via [`Shape::lead_at`]. `cont` says
    /// whether the line continues past this record (or stays open).
    pub(crate) fn push_record_cut(
        &mut self,
        rec: &RecMeta,
        entries: &[(u8, u32)],
        reflow_limit: u32,
        nonempty: u32,
        keep_lead: bool,
        cont: bool,
    ) {
        let start = self.d;
        let w0 = u64::from(self.w0.max(1));
        let before = self.written;
        let target = u64::from(reflow_limit);
        if rec.trivial {
            let take = target.min(u64::from(rec.cells));
            self.push_units(super::codec::K_NARROW, take);
        } else {
            let mut taken = 0u64;
            for &(tag, count) in entries {
                let kind = tag_kind(tag);
                if kind == K_LEAD {
                    if taken < target || (taken == target && keep_lead) {
                        self.push_units(K_LEAD, u64::from(count));
                    }
                    if taken >= target {
                        break;
                    }
                    continue;
                }
                if taken >= target {
                    break;
                }
                let rem = target - taken;
                let per = if kind == K_WIDE { 2 } else { 1 };
                let fit = rem / per;
                let take = u64::from(count).min(fit);
                if take > 0 {
                    self.push_units(kind, take);
                    taken += take * per;
                }
                if taken >= target {
                    // A K_LEAD sitting immediately at `target` may follow in
                    // the next entry; keep looping only if `keep_lead`.
                    if !keep_lead {
                        break;
                    }
                }
            }
        }
        if self.lead_end && !cont {
            self.take_lead_end();
        }
        let ne = u64::from(nonempty).min(target);
        if ne > 0 {
            self.n = start + ne;
        }
        let cells = self.written - before;
        let rows = if cont {
            cells / w0
        } else {
            cells.div_ceil(w0).max(1)
        };
        self.k0 = self.k0.saturating_add(rows);
    }

    /// Record that an open line's last cold row ends with a leading spacer, so
    /// reflow position `self.d` (the first hot cell) is a wide character even
    /// when no record storing it remains cold.
    pub(crate) fn mark_wide_end(&mut self) {
        if !self.is_wide(self.d) {
            self.push_wide(self.d, 1, 0);
            self.lead_end = true;
        }
    }

    /// Clear any trailing implied wide cell at `self.d` when an open line's
    /// last cold row no longer ends with a leading spacer at the active width.
    pub(crate) fn clear_lead_end(&mut self) {
        if self.lead_end {
            self.take_lead_end();
        }
    }

    /// Finish a single complete record built directly through [`Shape::push_units`]
    /// (without [`Shape::push_record`]), dropping any trailing implied wide cell
    /// and setting `n` and `k0`.
    pub(crate) fn finish_single_record(&mut self, tail_empty: u64, extra_rows: u64) {
        if self.lead_end {
            self.take_lead_end();
        }
        self.n = self.d.saturating_sub(tail_empty);
        let w0 = u64::from(self.w0.max(1));
        self.k0 = self.written.div_ceil(w0).max(1).saturating_add(extra_rows);
    }

    /// Append `count` units of `kind` (a cell-map entry). Positions
    /// saturate; a line cannot hold `u64::MAX` cells.
    pub fn push_units(&mut self, kind: u8, count: u64) {
        if count == 0 {
            return;
        }
        if self.lead_end {
            self.take_lead_end();
        }
        match kind {
            K_WIDE => {
                self.push_wide(self.d, count, 2);
                self.d = self.d.saturating_add(count.saturating_mul(2));
                self.written = self.written.saturating_add(count.saturating_mul(2));
            }
            K_WIDE_LONE => {
                self.push_wide(self.d, count, 1);
                self.d = self.d.saturating_add(count);
                self.written = self.written.saturating_add(count);
            }
            K_LEAD => {
                self.push_lead(self.written, self.d, count);
                self.written = self.written.saturating_add(count);
                // Until another unit follows, the spacer says the next cell
                // is wide.
                self.push_wide(self.d, 1, 0);
                self.lead_end = true;
            }
            _ => {
                self.d = self.d.saturating_add(count);
                self.written = self.written.saturating_add(count);
            }
        }
    }

    /// Take back the wide character at `d` that a trailing leading spacer
    /// implied: the next unit is the line's own next cell.
    fn take_lead_end(&mut self) {
        self.lead_end = false;
        if let Some(last) = self.wide.last_mut() {
            debug_assert_eq!(last.last(), self.d, "the implied wide cell");
            if last.count == 1 {
                self.wide.pop();
            } else {
                last.count -= 1;
            }
        }
    }

    /// Wide characters at `start`, `start + stride`, ... (`count` of them).
    fn push_wide(&mut self, start: u64, count: u64, stride: u64) {
        let stride = if count == 1 { 0 } else { stride };
        if let Some(last) = self.wide.last_mut() {
            let gap = start.saturating_sub(last.last());
            // A run of one takes the stride of what follows it.
            let run_stride = if last.count == 1 { gap } else { last.stride };
            if (gap == 1 || gap == 2) && gap == run_stride && (stride == 0 || stride == gap) {
                last.stride = gap;
                last.count += count;
                return;
            }
        }
        self.wide.push(WideRun {
            start,
            count,
            stride: stride.max(1),
        });
    }

    /// `count` leading spacers from written position `written`, all before
    /// the wide character at reflow position `x`.
    fn push_lead(&mut self, written: u64, x: u64, count: u64) {
        let step = if count == 1 { 0 } else { 1 };
        if let Some(last) = self.leads.last_mut() {
            let gap = written.saturating_sub(last.last_written());
            let run_step = if last.count == 1 { gap } else { last.step };
            if gap >= 1 && gap == run_step && (step == 0 || step == gap) {
                last.step = gap;
                last.count += count;
                return;
            }
        }
        let before = self.leads.last().map_or(0, |r| r.before + r.count);
        self.leads.push(LeadRun {
            written,
            x,
            step: step.max(1),
            count,
            before,
        });
    }

    /// Whether reflow position `pos` is a `WIDE_CHAR` cell.
    pub fn is_wide(&self, pos: u64) -> bool {
        let i = self.wide.partition_point(|r| r.last() < pos);
        self.wide.get(i).is_some_and(|r| r.contains(pos))
    }

    /// The first run whose last wide character is at or after `pos`.
    #[inline]
    fn run_from(&self, pos: u64) -> Option<&WideRun> {
        self.wide.get(self.wide.partition_point(|r| r.last() < pos))
    }

    /// Leading spacers before wide characters at reflow positions up to and
    /// including `x`.
    pub fn leads_through(&self, x: u64) -> u64 {
        let i = self.leads.partition_point(|r| r.x <= x);
        match i.checked_sub(1).map(|j| &self.leads[j]) {
            None => 0,
            Some(r) if r.step == 1 => r.before + r.count,
            Some(r) => r.before + min(r.count, (x - r.x) / (r.step - 1) + 1),
        }
    }

    /// The written position of the cell at reflow position `x`, or, when a
    /// written row starts at `x`, of that row's first cell.
    pub fn written_pos(&self, x: u64) -> u64 {
        x.saturating_add(self.leads_through(x))
    }

    /// The written position of the leading spacer before the wide
    /// character at reflow position `x`, if one was written there.
    pub fn lead_at(&self, x: u64) -> Option<u64> {
        let i = self.leads.partition_point(|r| r.last_x() < x);
        let r = self.leads.get(i)?;
        if x < r.x {
            return None;
        }
        if r.step == 1 {
            // Spacers side by side all precede one wide character; the last
            // of them ends the row.
            return (x == r.x).then(|| r.last_written());
        }
        let off = x - r.x;
        (off % (r.step - 1) == 0).then(|| r.written + off / (r.step - 1) * r.step)
    }

    /// The reflow positions of the written leading spacers after `h`, in
    /// order.
    pub fn lead_xs_after(&self, h: u64) -> impl Iterator<Item = u64> + '_ {
        self.leads
            .iter()
            .flat_map(|r| (0..r.count).map(move |i| r.x_at(i)))
            .skip_while(move |&x| x <= h)
    }

    /// The first written leading spacer's wide character after `x`.
    pub(crate) fn next_lead_x_after(&self, x: u64) -> Option<u64> {
        let i = self.leads.partition_point(|r| r.last_x() <= x);
        let r = self.leads.get(i)?;
        if r.x > x || r.step == 1 {
            return Some(r.x);
        }
        let k = (x - r.x) / (r.step - 1) + 1;
        Some(r.x_at(k))
    }

    /// Calls `f`, in order, with each reflow position `x` of a wide
    /// character that a written leading spacer precedes and before which a
    /// row at width `c` from `h` ends with a spacer: one of the first
    /// `rows - 1` rows has `c - 1` cells and ends at `x`. A widening to `c`
    /// keeps those spacers.
    ///
    /// The work is in runs, not spacers: within a stretch of the row walk
    /// whose rows have `c - 1` cells, the row ends are an arithmetic
    /// progression, as are a lead run's positions, so each pair meets in
    /// a progression found in constant time. A line of ten million rows
    /// whose spacers all die costs a few steps.
    pub fn kept_leads(&self, h: u64, c: u32, rows: u64, mut f: impl FnMut(u64)) {
        let c1 = u64::from(c).saturating_sub(1);
        // `y`, the start of the row that ends at `x`, is a row of index at
        // most `last`.
        let Some(last) = rows.checked_sub(2) else {
            return;
        };
        if c < 2 {
            return;
        }
        let mut walk = self.rows(h, c);
        for run in &self.leads {
            work();
            // Side by side, the spacers all precede one wide character.
            let (x0, step, count) = if run.step == 1 {
                (run.x, 1, 1)
            } else {
                (run.x, run.step - 1, run.count)
            };
            let x_last = x0.saturating_add((count - 1).saturating_mul(step));
            let first = max(x0, h.saturating_add(c1));
            if first > x_last {
                continue;
            }
            let y_last = x_last - c1;
            walk.seek(first - c1);
            loop {
                work();
                if walk.index > last {
                    return;
                }
                if walk.start > y_last {
                    break;
                }
                let (len, avail) = walk.stretch();
                let avail = avail.max(1);
                if len == c1 {
                    // Rows start at `start + j (c - 1)` and end at the next
                    // start, for `j` up to `avail - 1` and the row limit.
                    let j_last = min(avail - 1, last - walk.index);
                    let ends = walk.start.saturating_add(c1);
                    let ends_last = walk.start.saturating_add((j_last + 1).saturating_mul(c1));
                    common(ends, c1, ends_last, x0, step, x_last, &mut f);
                }
                // The next stretch starts past this run's last row: the
                // next run may still end rows in this one.
                if walk.start.saturating_add(avail.saturating_mul(len)) > y_last {
                    break;
                }
                walk.skip_rows(avail);
            }
        }
    }

    /// Where the row that starts at `pos` ends at width `w` (at least 2):
    /// `pos + w`, or one less when the cell at `pos + w - 1` is a
    /// `WIDE_CHAR`, which the row then leaves for the next one, ending with
    /// a leading spacer. The grid's wrap rule, cell by cell.
    #[inline]
    pub fn next(&self, pos: u64, w: u32) -> u64 {
        let end = pos.saturating_add(u64::from(w.max(1)));
        if w >= 2 && self.is_wide(end - 1) {
            end - 1
        } else {
            end
        }
    }

    /// A walk over the row starts at width `w` from the row start `h`.
    pub fn rows(&self, h: u64, w: u32) -> Rows<'_> {
        Rows {
            shape: self,
            w: u64::from(w.max(1)),
            index: 0,
            prev: h,
            start: h,
        }
    }

    /// The start of row `r` from `h`.
    pub fn boundary(&self, h: u64, r: u64, w: u32) -> u64 {
        let mut rows = self.rows(h, w);
        rows.skip_rows(r);
        rows.start
    }

    /// The rows from `h` that cover `[h, x)`.
    pub fn rows_to(&self, h: u64, x: u64, w: u32) -> u64 {
        if x <= h {
            return 0;
        }
        let mut rows = self.rows(h, w);
        rows.seek(x);
        rows.index
    }

    /// The index and start of the row (from `h`) that holds `pos`.
    pub fn row_of(&self, h: u64, pos: u64, w: u32) -> (u64, u64) {
        if pos < h {
            return (0, h);
        }
        let mut rows = self.rows(h, w);
        rows.seek(pos.saturating_add(1));
        (rows.index - 1, rows.prev)
    }

    /// The index and position of the first row start (from `h`) after `x`;
    /// `None` is before every position.
    pub fn first_start_after(&self, h: u64, x: Option<u64>, w: u32) -> (u64, u64) {
        match x {
            Some(x) if x >= h => {
                let mut rows = self.rows(h, w);
                rows.seek(x.saturating_add(1));
                (rows.index, rows.start)
            }
            _ => (0, h),
        }
    }
}

/// Row starts of a line at one width, walked forward from a row start.
/// Each step jumps over every row that a run of narrow cells, or a run of
/// wide characters, makes the same length.
#[derive(Clone, Debug)]
pub struct Rows<'a> {
    shape: &'a Shape,
    w: u64,
    /// Rows walked.
    pub index: u64,
    /// The start of the row before `start` (the walk's start, before any
    /// step).
    pub prev: u64,
    /// The current row start.
    pub start: u64,
}

/// How far a walk goes.
#[derive(Clone, Copy)]
enum Target {
    Rows(u64),
    Pos(u64),
}

impl Rows<'_> {
    /// Walk `rows` rows on.
    pub fn skip_rows(&mut self, rows: u64) {
        let target = self.index.saturating_add(rows);
        self.walk(Target::Rows(target));
    }

    /// Walk to the first row start at or after `x`.
    pub fn seek(&mut self, x: u64) {
        self.walk(Target::Pos(x));
    }

    /// The length of the next row, and how many rows from here have it.
    fn stretch(&self) -> (u64, u64) {
        let w = self.w;
        if w < 2 {
            return (w, u64::MAX);
        }
        let last = self.start.saturating_add(w - 1);
        let Some(run) = self.shape.run_from(last) else {
            return (w, u64::MAX);
        };
        if last < run.start {
            // Rows of `w` until one's last cell reaches the run.
            return (w, (run.start - last).div_ceil(w));
        }
        let off = last - run.start;
        let span = run.last() - last;
        if run.stride == 1 || off % 2 == 0 {
            // The row's last cell is wide: rows of `w - 1`. With an odd
            // width (or wide characters side by side) every following row
            // in the run ends on one too.
            let more = if run.stride == 1 || w % 2 == 1 {
                span / (w - 1) + 1
            } else {
                1
            };
            (w - 1, more)
        } else {
            // It is a spacer. With an even width every following row in the
            // run ends on one too.
            let more = if w % 2 == 0 { span / w + 1 } else { 1 };
            (w, more)
        }
    }

    fn walk(&mut self, target: Target) {
        loop {
            work();
            let want = match target {
                Target::Rows(r) if self.index >= r => return,
                Target::Rows(r) => r - self.index,
                Target::Pos(x) if self.start >= x => return,
                Target::Pos(_) => 0,
            };
            let (len, avail) = self.stretch();
            let len = len.max(1);
            let need = match target {
                Target::Rows(_) => want,
                Target::Pos(x) => (x - self.start).div_ceil(len),
            };
            let t = min(avail, need).max(1);
            self.prev = self.start.saturating_add((t - 1).saturating_mul(len));
            self.start = self.prev.saturating_add(len);
            self.index = self.index.saturating_add(t);
            if self.start == u64::MAX {
                return;
            }
        }
    }
}

/// Calls `f`, in order, with the values that `a, a + p, ...` up to `a_last`
/// and `b, b + q, ...` up to `b_last` share (`p` at most `u32::MAX`, `p`
/// and `q` at least 1): from the first, every `lcm(p, q)`.
fn common(a: u64, p: u64, a_last: u64, b: u64, q: u64, b_last: u64, f: &mut impl FnMut(u64)) {
    let (lo, hi) = (max(a, b), min(a_last, b_last));
    if lo > hi {
        return;
    }
    // x = b + j q with b + j q = a (mod p): solvable when gcd(p, q) divides
    // a - b, and then j is fixed modulo p / gcd and x modulo lcm(p, q).
    // Working modulo `p` keeps every product below 2^64.
    let (p, q) = (i128::from(p.max(1)), i128::from(q.max(1)));
    let (g, s) = gcd_inverse(q, p);
    let diff = i128::from(a) - i128::from(b);
    if diff % g != 0 {
        return;
    }
    let (pg, lcm) = (p / g, p / g * q);
    let j = (s.rem_euclid(pg) * (diff / g).rem_euclid(pg)).rem_euclid(pg);
    let x = i128::from(b) + j * q;
    let Ok(mut x) = u64::try_from(i128::from(lo) + (x - i128::from(lo)).rem_euclid(lcm)) else {
        return;
    };
    let period = u64::try_from(lcm).unwrap_or(u64::MAX);
    while x <= hi {
        work();
        f(x);
        match x.checked_add(period) {
            Some(next) => x = next,
            None => break,
        }
    }
}

/// `gcd(p, q)` and an `s` with `s * p = gcd (mod q)`, for `p` and `q`
/// below 2^64.
fn gcd_inverse(p: i128, q: i128) -> (i128, i128) {
    let (mut r0, mut r1, mut s0, mut s1) = (p, q, 1i128, 0i128);
    while r1 != 0 {
        let t = r0 / r1;
        (r0, r1) = (r1, r0 - t * r1);
        (s0, s1) = (s1, s0 - t * s1);
    }
    (r0, s0)
}

#[cfg(test)]
impl Shape {
    /// A shape from its runs, for tests whose lines are too long to push
    /// unit by unit. The runs must be what pushing the units would give.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_runs(
        w0: u32,
        k0: u64,
        d: u64,
        n: u64,
        written: u64,
        wide: Vec<WideRun>,
        leads: Vec<LeadRun>,
        lead_end: bool,
    ) -> Self {
        Self {
            w0,
            k0,
            d,
            n,
            written,
            wide,
            leads,
            lead_end,
        }
    }
}

/// One step of a walk, counted in tests.
#[inline]
fn work() {
    #[cfg(test)]
    counter::step();
}

/// Counts walk steps in tests, so they can check that a walk's work
/// follows a line's runs, not its rows or spacers.
#[cfg(test)]
pub(crate) mod counter {
    use std::cell::Cell;

    thread_local! {
        static STEPS: Cell<u64> = const { Cell::new(0) };
    }

    pub(crate) fn step() {
        STEPS.with(|s| s.set(s.get() + 1));
    }

    /// The steps since the last call, on this thread.
    pub(crate) fn take() -> u64 {
        STEPS.with(|s| s.replace(0))
    }
}
