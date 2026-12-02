//! Cold-line rewrap: exactly what the grid's eager reflow would do to a
//! regular line, evaluated lazily from its shape (design section 5.3).
//!
//! A cold line is its written cells plus a [`State`]. Everything here comes
//! from one function, [`next`] (where a row that starts at a position ends
//! at a width): the recount ([`step`], [`rows_nat`]), the open newest line
//! and its [`Carry`] into the hot rows ([`step_open`]), the rows
//! ([`materialize`]) and the display-offset change ([`offset_delta`]). A
//! column change reads only the shape, never the cells, and walks a line's
//! runs, not its rows: a line can hold millions of rows. Per-row
//! attribution lists stay in [`super::reference`], whose rows exist anyway.

use std::cmp::{max, min};
use std::ops::Range;

use crate::grid::Row;
use crate::term::cell::{Cell, Flags};

use super::shape::Shape;

/// [`State::l`] when nothing has been cut.
pub const ALL: u64 = u64::MAX;

/// A sorted set of reflow positions; empty for nearly every line, and then
/// it allocates nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmallSet(Vec<u64>);

impl SmallSet {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn contains(&self, x: u64) -> bool {
        self.0.binary_search(&x).is_ok()
    }

    pub fn insert(&mut self, x: u64) {
        if let Err(i) = self.0.binary_search(&x) {
            self.0.insert(i, x);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn retain_after(&mut self, h: u64) {
        self.0.retain(|&x| x > h);
    }

    pub(crate) fn retain_le(&mut self, end: u64) {
        self.0.retain(|&x| x <= end);
    }

    pub(crate) fn retain_lt(&mut self, end: u64) {
        self.0.retain(|&x| x < end);
    }

    pub(crate) fn shift_down(&mut self, delta: u64) {
        for x in &mut self.0 {
            *x = x.saturating_sub(delta);
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.0.capacity() * std::mem::size_of::<u64>()
    }
}

impl FromIterator<u64> for SmallSet {
    fn from_iter<I: IntoIterator<Item = u64>>(iter: I) -> Self {
        let mut v: Vec<u64> = iter.into_iter().collect();
        v.sort_unstable();
        v.dedup();
        Self(v)
    }
}

/// The mutable part of a cold line. Most lines never store one: theirs is
/// the [`natural`] state, which the shape alone gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// Where the line starts: rows evicted from the front of the oldest
    /// line move it. 0 for every other line.
    pub h: u64,
    /// Rows at the current width.
    pub k: u64,
    /// Cells at and past this reflow position are default (trailing blanks
    /// a narrowing cut). [`ALL`] when nothing was cut.
    pub l: u64,
    /// No column change since the line was written: its rows are exactly
    /// the written ones, with every written leading spacer and its
    /// attributes (`alive` is then unused).
    pub written: bool,
    /// After column changes, the written leading spacers still in place, by
    /// the reflow position of the wide character each precedes. A widening
    /// keeps one where a row it pulls ends exactly on it; a narrowing drops
    /// them all.
    pub alive: SmallSet,
}

/// What the grid's reflow loop holds when it reaches the first hot row of
/// an open line (design section 5.3, open lines). The hot pass starts from
/// it. It is always shorter than one row at the new width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Carry {
    /// Nothing: the first hot row starts a row of its own.
    None,
    /// The line's cells at these reflow positions, fewer than the new
    /// width. A narrowing holds them in `buffered` and puts them in front
    /// of the first hot row. A widening holds them as the row being filled,
    /// which wraps, and pulls the first hot row into it.
    Cells(Range<u64>),
    /// A widening's lone leading spacer. A pull took all of the last cold
    /// row except its spacer, which stayed behind as a row of its own. The
    /// first hot row is pulled into that row, which drops the spacer.
    Spacer,
}

impl Carry {
    /// The cells carried; the spacer counts one.
    pub fn len(&self) -> u64 {
        match self {
            Carry::None => 0,
            Carry::Cells(r) => r.end.saturating_sub(r.start),
            Carry::Spacer => 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Carry::None
    }
}

/// Where the row that starts at `pos` ends at width `w` ([`Shape::next`]).
#[inline]
pub fn next(shape: &Shape, pos: u64, w: u32) -> u64 {
    shape.next(pos, w)
}

/// Rows a regular line takes at width `w` from `h` with nothing cut: the
/// rows that cover `[h, n)`, at least one.
pub fn rows_nat(shape: &Shape, h: u64, w: u32) -> u64 {
    shape.rows_to(h, max(shape.n, h), w).max(1)
}

/// The state of a line that stores none.
pub fn natural(shape: &Shape, h: u64, w: u32, written: bool) -> State {
    State {
        h,
        k: rows_nat(shape, h, w),
        l: ALL,
        written,
        alive: SmallSet::new(),
    }
}

/// The state of a line as it was written.
pub fn written_state(shape: &Shape) -> State {
    State {
        h: 0,
        k: shape.k0.max(1),
        l: ALL,
        written: true,
        alive: SmallSet::new(),
    }
}

/// Whether `st` is the natural state at width `w`, so need not be stored.
pub fn is_natural(shape: &Shape, st: &State, w: u32) -> bool {
    st.h == 0 && st.l == ALL && st.k == rows_nat(shape, 0, w) && (st.written || st.alive.is_empty())
}

/// One column change, `w` to `c` (both at least 2), of a complete regular
/// line: the grid's `shrink_columns` or `grow_columns` on this line alone.
/// Allocates nothing unless printed spacers survive.
pub fn step(shape: &Shape, st: &State, w: u32, c: u32) -> State {
    debug_assert!(w >= 2 && c >= 2, "a column change from {w} to {c}");
    if w == c {
        return st.clone();
    }
    let (k, l) = closed_rows(shape, st, w, c);
    let alive = if c < w {
        SmallSet::new()
    } else {
        survivors(shape, st, c, k)
    };
    State {
        h: st.h,
        k,
        l: cut(shape, l),
        written: false,
        alive,
    }
}

/// One column change of the cold part of an open line: its `st.k` rows,
/// every one of which wraps into a row the hot ring holds. The rows are
/// stepped up to `e`, the end of the last cold row, and no further.
/// Returns the state of the rows that stay cold and the [`Carry`] the hot
/// pass starts from. The carried cells leave the line, so `l` moves to
/// where they start. A narrowing keeps at least one row; a widening can
/// carry the whole cold part, which leaves the line no rows (`k == 0`).
pub fn step_open(shape: &Shape, st: &State, w: u32, c: u32) -> (State, Carry) {
    debug_assert!(w >= 2 && c >= 2, "a column change from {w} to {c}");
    if w == c {
        return (st.clone(), Carry::None);
    }
    let open = open_rows(shape, st, w, c);
    let alive = if c < w {
        SmallSet::new()
    } else {
        // The last cold row ends with a spacer too.
        survivors(shape, st, c, open.k.saturating_add(1))
    };
    let next = State {
        h: st.h,
        k: open.k,
        l: cut(shape, min(st.l, open.end)),
        written: false,
        alive,
    };
    (next, open.carry)
}

/// `l` when cutting at `l`: [`ALL`] once nothing stored is past it.
fn cut(shape: &Shape, l: u64) -> u64 {
    if l >= shape.d { ALL } else { l }
}

/// Rows and cut of a complete line after a column change.
fn closed_rows(shape: &Shape, st: &State, w: u32, c: u32) -> (u64, u64) {
    let (h, k) = (st.h, st.k.max(1));
    let (wl, cl) = (u64::from(w), u64::from(c));
    // The start of the old last row, and where the line's content ends.
    let p = shape.boundary(h, k - 1, w);
    let e = max(p, shape.n);
    if c < w {
        // A narrowing carries the tail of each old row that is shorter than
        // `c` into the next, so the last old row is rebuilt from the first
        // new row start past `p - c`. (With wide characters two starts can
        // fall within `c` of `p`; the row holding `p` is not the right one.)
        let (ai, a) = shape.first_start_after(h, p.checked_sub(cl), c);
        let a_end = a.saturating_add(cl);
        if e <= a_end {
            (ai + 1, min(st.l, a_end))
        } else {
            (shape.rows_to(h, e, c), min(st.l, e))
        }
    } else {
        // A widening pulls each next row into the one before; the last old
        // row survives only if what is left of it holds content.
        let (si, s) = shape.row_of(h, p, c);
        if s == p || p.saturating_add(wl) <= s.saturating_add(cl) {
            (si + 1, st.l)
        } else {
            let t = shape.next(s, c);
            if e > t {
                (si + 2, st.l)
            } else {
                (si + 1, min(st.l, t))
            }
        }
    }
}

/// An open line's cold part after a column change: the rows that stay
/// cold, where they end, and the carry.
struct Open {
    k: u64,
    end: u64,
    carry: Carry,
}

fn open_rows(shape: &Shape, st: &State, w: u32, c: u32) -> Open {
    let (h, k) = (st.h, st.k);
    let cl = u64::from(c);
    // The cold part ends where its last row does. A trailing leading spacer
    // makes the shape list the first hot cell as wide, so that row ends
    // before it as the written one did.
    let mut old = shape.rows(h, w);
    old.skip_rows(k);
    let e = old.start;
    if c < w {
        // The loop pushes the new rows that start before `a`, the first new
        // row start past `e - c`, and holds `[a, e)` in `buffered`.
        let (ai, a) = shape.first_start_after(h, e.checked_sub(cl), c);
        let carry = if a < e {
            Carry::Cells(a..e)
        } else {
            Carry::None
        };
        return Open {
            k: ai,
            end: a,
            carry,
        };
    }
    // The new rows that end at or before `e` stay cold; the one still being
    // filled at `e` is the carry.
    let mut new = shape.rows(h, c);
    new.seek(e);
    if new.start > e {
        return Open {
            k: new.index - 1,
            end: new.prev,
            carry: Carry::Cells(new.prev..e),
        };
    }
    // A new row ends at `e`.
    let last_lead = k > 0 && e - old.prev == u64::from(w) - 1;
    if new.index > 0 && e - new.prev < cl && !last_lead {
        // It ends with a spacer before a wide character at `e` (a cell the
        // shape holds past the cold rows), which the loop adds only when it
        // pulls the first hot row in. Until then the row is being filled.
        return Open {
            k: new.index - 1,
            end: new.prev,
            carry: Carry::Cells(new.prev..e),
        };
    }
    // If it holds `c` cells and the last old row ended with a spacer, the
    // pull took all of that row but the spacer. (With `c - 1` cells it took
    // the spacer too, and the row is full.)
    let spacer = last_lead && new.index > 0 && e - new.prev == cl;
    Open {
        k: new.index,
        end: e,
        carry: if spacer { Carry::Spacer } else { Carry::None },
    }
}

/// The written leading spacers a widening to `c` keeps: those where a new
/// row among the first `rows` ends with a spacer before the same wide
/// character. The last row of a complete line ends no other way, so it is
/// not among them; an open line's last cold row is. The work follows the
/// line's runs and the spacers kept, never the spacers that die
/// ([`Shape::kept_leads`]); after a widening only the kept ones are left
/// to check.
pub(crate) fn survivors(shape: &Shape, st: &State, c: u32, rows: u64) -> SmallSet {
    let mut keep = SmallSet::new();
    if st.written {
        shape.kept_leads(st.h, c, rows, |x| {
            if keep.0.last() != Some(&x) {
                keep.0.push(x);
            }
        });
        return keep;
    }
    let mut walk = shape.rows(st.h, c);
    for x in st.alive.iter() {
        if x <= st.h {
            continue;
        }
        walk.seek(x);
        if walk.start == x && walk.index < rows && x - walk.prev == u64::from(c) - 1 {
            keep.0.push(x);
        }
    }
    keep
}

/// The display-offset change a column change makes for the line's last
/// `below` old rows, those under the view's bottom edge. The grid counts
/// it per old row: a narrowing adds the rows it pushes while processing the
/// row, less the row's own, and a widening takes one off for each row it
/// pulls empty. `open`: the line is the cold part of an open line, stepped
/// by [`step_open`].
///
/// The sum takes a few walks over the line's runs, not its rows: it is the
/// rows the loop has pushed when it is done with the line, less those it
/// had pushed when it reached the first row below the view, less `below`.
pub fn offset_delta(shape: &Shape, st: &State, w: u32, c: u32, open: bool, below: u64) -> i64 {
    let k = if open { st.k } else { st.k.max(1) };
    let below = min(below, k);
    if below == 0 || w == c {
        return 0;
    }
    let (h, cl) = (st.h, u64::from(c));
    let done = if open {
        let open = open_rows(shape, st, w, c);
        // A widening's carry is a row the loop has pushed; a narrowing's
        // is still buffered.
        open.k + u64::from(c > w && !open.carry.is_empty())
    } else {
        closed_rows(shape, st, w, c).0
    };
    let j = k - below;
    let at = if j == 0 {
        0
    } else {
        let mut old = shape.rows(h, w);
        old.skip_rows(j);
        let b = old.start;
        if c < w {
            // Old row `j` starts from the tail the row before it left in
            // `buffered`: the first new row start past `b - c`.
            shape.first_start_after(h, b.checked_sub(cl), c).0
        } else {
            // The new rows that cover `[h, b)`, and the spacer a pull left
            // behind as a row when it took all of row `j - 1` but that.
            let mut new = shape.rows(h, c);
            new.seek(b);
            let spacer = new.start == b
                && new.index > 0
                && b - new.prev == cl
                && b - old.prev == u64::from(w) - 1;
            new.index + u64::from(spacer)
        }
    };
    signed(done) - signed(min(at, done)) - signed(below)
}

fn signed(x: u64) -> i64 {
    i64::try_from(x).unwrap_or(i64::MAX)
}

/// Evict the first `rows` rows of a line (the oldest line, in part). At
/// least one row stays.
pub fn trim_front(shape: &Shape, st: &State, w: u32, rows: u64) -> State {
    let r = min(rows, st.k.saturating_sub(1));
    let h = shape.boundary(st.h, r, w);
    let mut alive = st.alive.clone();
    alive.retain_after(h);
    State {
        h,
        k: st.k - r,
        l: st.l,
        written: st.written,
        alive,
    }
}

/// A leading spacer as reflow inserts one.
fn lead_spacer() -> Cell {
    let mut cell = Cell::default();
    cell.flags.insert(Flags::LEADING_WIDE_CHAR_SPACER);
    cell
}

/// The line's cells at written positions, from written cells that start at
/// written position `base`: a cell outside them reads as default, and
/// `strip` is removed from each.
struct Cells<'a> {
    written: &'a [Cell],
    base: u64,
    strip: Flags,
}

impl Cells<'_> {
    fn at(&self, wpos: u64) -> Cell {
        let found = wpos
            .checked_sub(self.base)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| self.written.get(i));
        match found {
            Some(cell) => {
                let mut cell = cell.clone();
                cell.flags.remove(self.strip);
                cell
            }
            None => Cell::default(),
        }
    }

    /// The cells at reflow positions `range`, default from `cut` on.
    fn reflow(&self, shape: &Shape, range: Range<u64>, cut: u64, out: &mut Vec<Cell>) {
        let mut wpos = shape.written_pos(range.start);
        let mut lead = shape.next_lead_x_after(range.start);
        for x in range {
            if Some(x) == lead {
                wpos = shape.written_pos(x);
                lead = shape.next_lead_x_after(x);
            }
            out.push(if x < cut {
                self.at(wpos)
            } else {
                Cell::default()
            });
            wpos = wpos.saturating_add(1);
        }
    }
}

/// Rows `first..first + count` of a regular line at width `w` in state
/// `st`, one at a time: the line has exactly `st.k` rows of `w` cells.
/// `open`: the line is an open line's cold part, so its last row wraps
/// too. `written` holds the line's written cells (leading spacers
/// included; the last row's trailing defaults and the implied wraps not);
/// `strip` is removed from every cell (partial wraps cleared since the line
/// was written).
#[allow(clippy::too_many_arguments)]
pub fn materialize(
    shape: &Shape,
    written: &[Cell],
    st: &State,
    w: u32,
    open: bool,
    strip: Flags,
    first: u64,
    count: u32,
    out: &mut impl FnMut(Row<Cell>),
) {
    materialize_from(shape, written, 0, st, w, open, strip, first, count, out);
}

/// [`materialize`] from part of the written cells: `written` holds them
/// from written position `base` on, and a cell outside it reads as
/// default, so it must cover the rows asked for.
#[allow(clippy::too_many_arguments)]
pub fn materialize_from(
    shape: &Shape,
    written: &[Cell],
    base: u64,
    st: &State,
    w: u32,
    open: bool,
    strip: Flags,
    first: u64,
    count: u32,
    out: &mut impl FnMut(Row<Cell>),
) {
    let k = st.k;
    let (r0, r1) = (
        min(first, k),
        min(first.saturating_add(u64::from(count)), k),
    );
    if r0 >= r1 || w == 0 {
        return;
    }
    let cells = Cells {
        written,
        base,
        strip,
    };
    let width = w as usize;
    let wl = u64::from(w);
    let wraps = |r: u64| open || r + 1 < k;
    if st.written && w == shape.w0 {
        let ws = shape.written_pos(st.h);
        for r in r0..r1 {
            let start = ws.saturating_add(r.saturating_mul(wl));
            let mut row: Vec<Cell> = (0..wl).map(|i| cells.at(start.saturating_add(i))).collect();
            if wraps(r) {
                row[width - 1].flags.insert(Flags::WRAPLINE);
            }
            out(Row::from_vec(row, width));
        }
        return;
    }
    let cut = min(st.l, shape.d);
    let mut pos = shape.boundary(st.h, r0, w);
    for r in r0..r1 {
        let end = if wraps(r) {
            shape.next(pos, w)
        } else {
            pos.saturating_add(wl)
        };
        let mut row = Vec::with_capacity(width);
        cells.reflow(shape, pos..end, cut, &mut row);
        if wraps(r) && row.len() < width {
            // A written spacer that a widening kept keeps its attributes.
            let kept = if st.written {
                None
            } else {
                st.alive.contains(end).then_some(end)
            };
            let kept = kept.and_then(|x| shape.lead_at(x)).map(|x| cells.at(x));
            row.push(kept.unwrap_or_else(lead_spacer));
        }
        row.resize_with(width, Cell::default);
        if wraps(r) {
            row[width - 1].flags.insert(Flags::WRAPLINE);
        }
        out(Row::from_vec(row, width));
        pos = end;
    }
}

/// Rebuild one row (`row_idx`, `< st.k`) of a regular line directly into `out`,
/// reusing `out`'s buffer instead of allocating a new [`Row`]. `written` holds
/// the line's written cells from written position `base` on.
#[allow(clippy::too_many_arguments)]
pub(crate) fn materialize_row_into(
    shape: &Shape,
    written: &[Cell],
    base: u64,
    st: &State,
    w: u32,
    open: bool,
    strip: Flags,
    row_idx: u64,
    out: &mut Row<Cell>,
) {
    if row_idx >= st.k || w == 0 {
        out.refill(|row| row.resize_with(w as usize, Cell::default));
        return;
    }
    let cells = Cells {
        written,
        base,
        strip,
    };
    let width = w as usize;
    let wl = u64::from(w);
    let wraps = open || row_idx + 1 < st.k;
    if st.written && w == shape.w0 {
        let ws = shape.written_pos(st.h);
        let start = ws.saturating_add(row_idx.saturating_mul(wl));
        out.refill(|row| {
            row.reserve(width);
            for i in 0..wl {
                row.push(cells.at(start.saturating_add(i)));
            }
            if wraps {
                row[width - 1].flags.insert(Flags::WRAPLINE);
            }
        });
        return;
    }
    let cut = min(st.l, shape.d);
    let pos = shape.boundary(st.h, row_idx, w);
    let end = if wraps {
        shape.next(pos, w)
    } else {
        pos.saturating_add(wl)
    };
    out.refill(|row| {
        row.reserve(width);
        cells.reflow(shape, pos..end, cut, row);
        if wraps && row.len() < width {
            let kept = if st.written {
                None
            } else {
                st.alive.contains(end).then_some(end)
            };
            let kept = kept.and_then(|x| shape.lead_at(x)).map(|x| cells.at(x));
            row.push(kept.unwrap_or_else(lead_spacer));
        }
        row.resize_with(width, Cell::default);
        if wraps {
            row[width - 1].flags.insert(Flags::WRAPLINE);
        }
    });
}

/// The cells `carry` hands the hot pass, from the line's written cells
/// (from written position `base` on). `widening`: whether the step widened;
/// `strip` is removed from every cell. A widening's carry is a row being
/// filled, so its last cell wraps. The carried cells all lie before the
/// line's cut: a cut is never before its last row's start, and a carry
/// ends where the cold rows do.
pub fn carry_cells(
    shape: &Shape,
    written: &[Cell],
    base: u64,
    carry: &Carry,
    widening: bool,
    strip: Flags,
) -> Vec<Cell> {
    let mut out = match carry {
        Carry::None => return Vec::new(),
        Carry::Cells(range) => {
            let cells = Cells {
                written,
                base,
                strip,
            };
            let mut out = Vec::with_capacity(carry.len().try_into().unwrap_or(0));
            cells.reflow(shape, range.clone(), shape.d, &mut out);
            out
        }
        Carry::Spacer => vec![lead_spacer()],
    };
    if widening && let Some(last) = out.last_mut() {
        last.flags.insert(Flags::WRAPLINE);
    }
    out
}
