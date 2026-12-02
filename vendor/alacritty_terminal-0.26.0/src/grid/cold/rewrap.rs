//! Cold-line rewrap: exactly what the grid's eager reflow would do to a
//! regular line, evaluated lazily from its shape (design section 5.3).
//!
//! A cold line is its written cells plus a [`State`]. Everything here comes
//! from one function, [`next`] (where a row that starts at a position ends
//! at a width): the recount ([`step`], [`rows_nat`]), the rows
//! ([`materialize`]) and the display-offset attribution. A column change
//! reads only the shape, never the cells.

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

    fn retain_after(&mut self, h: u64) {
        self.0.retain(|&x| x > h);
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

/// Per original row of a line, oldest first, how a column change moves the
/// rows below the view: `+n` for rows a narrowing adds while processing it,
/// `-1` when a widening drops it.
pub type Attribution = Vec<i32>;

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

/// One column change, `w` to `c` (both at least 2), of a regular line: the
/// grid's `shrink_columns` or `grow_columns` on this line alone, and the
/// attribution of its rows.
pub fn step(shape: &Shape, st: &State, w: u32, c: u32) -> (State, Attribution) {
    let next = step_state(shape, st, w, c);
    let attribution = attribution(shape, st, &next, w, c);
    (next, attribution)
}

/// [`step`] without the attribution: no allocation unless spacers survive.
pub fn step_state(shape: &Shape, st: &State, w: u32, c: u32) -> State {
    debug_assert!(w >= 2 && c >= 2, "a column change from {w} to {c}");
    if w == c {
        return st.clone();
    }
    let (h, k) = (st.h, st.k.max(1));
    let (wl, cl) = (u64::from(w), u64::from(c));
    // The start of the old last row, and where the line's content ends.
    let p = shape.boundary(h, k - 1, w);
    let e = max(p, shape.n);
    let (k2, l2) = if c < w {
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
    };
    let l2 = if l2 >= shape.d { ALL } else { l2 };
    let alive = if c < w {
        SmallSet::new()
    } else {
        survivors(shape, st, c, k2)
    };
    State {
        h,
        k: k2,
        l: l2,
        written: false,
        alive,
    }
}

/// The written leading spacers a widening to `c` keeps: those where a new
/// row (not the last) ends with a spacer before the same wide character.
fn survivors(shape: &Shape, st: &State, c: u32, k2: u64) -> SmallSet {
    let mut rows = shape.rows(st.h, c);
    let mut keep = SmallSet::new();
    let mut check = |x: u64| {
        if x <= st.h {
            return;
        }
        rows.seek(x);
        if rows.start == x && rows.index < k2 && x - rows.prev == u64::from(c) - 1 {
            keep.0.push(x);
        }
    };
    if st.written {
        shape.lead_xs_after(st.h).for_each(&mut check);
    } else {
        st.alive.iter().for_each(&mut check);
    }
    keep
}

/// Per old row, how the step from `st` to `next` moves the rows below the
/// view. Streams over the line's rows: `O(k + k')` row walks.
fn attribution(shape: &Shape, st: &State, next: &State, w: u32, c: u32) -> Attribution {
    let k = st.k.max(1);
    let mut out = vec![0; usize::try_from(k).unwrap_or(usize::MAX)];
    if w == c {
        return out;
    }
    if c < w {
        narrow_attribution(shape, st, next.k, w, c, |j, a| out[j as usize] = a);
    } else {
        grow_attribution(shape, st, w, c, |j| out[j as usize] = -1);
    }
    out
}

/// The sum of the attribution of the line's last `rows` old rows: the
/// change to the display offset when those rows are below the view. For a
/// narrowing, a few row walks; for a widening, one pass over the rows.
pub fn attribution_below(shape: &Shape, st: &State, w: u32, c: u32, rows: u64) -> i64 {
    let k = st.k.max(1);
    let b = min(rows, k);
    if b == 0 || w == c {
        return 0;
    }
    if c < w {
        let k2 = step_state(shape, st, w, c).k;
        let j0 = k - b;
        let idx = if j0 == 0 {
            0
        } else {
            let b_j = shape.boundary(st.h, j0, w);
            shape
                .first_start_after(st.h, b_j.checked_sub(u64::from(c)), c)
                .0
        };
        return (k2 - min(idx, k2)) as i64 - b as i64;
    }
    let mut dropped = 0i64;
    grow_attribution(shape, st, w, c, |j| {
        if j >= k - b {
            dropped += 1;
        }
    });
    -dropped
}

/// A narrowing pushes each new row while processing the old row from whose
/// carried tail the new row starts: old row `j` owns the new rows from the
/// first new start past `b_j - c` (its own start for the first row) up to
/// the next old row's. `f(j, owned - 1)` for each old row.
fn narrow_attribution(
    shape: &Shape,
    st: &State,
    k2: u64,
    w: u32,
    c: u32,
    mut f: impl FnMut(u64, i32),
) {
    let k = st.k.max(1);
    let mut old = shape.rows(st.h, w);
    let mut new = shape.rows(st.h, c);
    let mut owner = 0u64;
    for j in 1..k {
        old.skip_rows(1);
        let idx = match old.start.checked_sub(u64::from(c)) {
            Some(x) if x >= st.h => {
                new.seek(x.saturating_add(1));
                new.index
            }
            _ => 0,
        };
        f(j - 1, (min(idx, k2) - min(owner, k2)) as i32 - 1);
        owner = idx;
    }
    f(k - 1, (k2 - min(owner, k2)) as i32 - 1);
}

/// Which old rows a widening drops: the grid's pull loop run on row lengths
/// alone. A row ending with a leading spacer holds one more cell than its
/// content; when a pull stops just before that spacer, the one-cell
/// remainder survives as a row and the next old row is the one dropped.
/// `f(j)` for each dropped row.
fn grow_attribution(shape: &Shape, st: &State, w: u32, c: u32, mut f: impl FnMut(u64)) {
    let (wl, cl) = (u64::from(w), u64::from(c));
    let k = st.k.max(1);
    let mut old = shape.rows(st.h, w);
    let p = shape.boundary(st.h, k - 1, w);
    let e = max(p, shape.n);
    // The row being filled: its length, whether it ends with a spacer, and
    // whether it wraps.
    let mut cur: Option<(u64, bool, bool)> = None;
    for j in 0..k {
        let last = j + 1 == k;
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
                    f(j);
                    let pulled_lead = lead && pull == row_len;
                    Some((filled, pulled_lead || new_lead, !last))
                } else {
                    Some((rest, lead, !last))
                }
            }
            _ => Some((row_len, lead, !last)),
        };
    }
}

/// Evict the first `rows` rows of a line (the oldest line, in part).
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

/// The rows of a regular line at width `w` in state `st`, appended to
/// `out`: exactly `st.k` rows of `w` cells. `written` holds the line's
/// written cells (leading spacers included, trailing defaults of its last
/// row and implied wraps not); `strip` is removed from every cell (partial
/// wraps cleared since the line was written).
pub fn materialize(
    shape: &Shape,
    written: &[Cell],
    st: &State,
    w: u32,
    strip: Flags,
    out: &mut Vec<Row<Cell>>,
) {
    materialize_rows(shape, written, 0, st, w, strip, 0..st.k, out);
}

/// [`materialize`] for rows `rows` of the line only. `written` holds the
/// written cells from written position `base` on; a cell outside it reads
/// as default, so it must cover the rows asked for.
#[allow(clippy::too_many_arguments)]
pub fn materialize_rows(
    shape: &Shape,
    written: &[Cell],
    base: u64,
    st: &State,
    w: u32,
    strip: Flags,
    rows: Range<u64>,
    out: &mut Vec<Row<Cell>>,
) {
    let k = st.k;
    let (r0, r1) = (min(rows.start, k), min(rows.end, k));
    if r0 >= r1 || w == 0 {
        return;
    }
    let width = w as usize;
    let wl = u64::from(w);
    let cell_at = |wpos: u64| -> Cell {
        let found = wpos
            .checked_sub(base)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| written.get(i));
        match found {
            Some(cell) => {
                let mut cell = cell.clone();
                cell.flags.remove(strip);
                cell
            }
            None => Cell::default(),
        }
    };
    if st.written && w == shape.w0 {
        let ws = shape.written_pos(st.h);
        for r in r0..r1 {
            let start = ws.saturating_add(r.saturating_mul(wl));
            let mut cells: Vec<Cell> = (0..wl).map(|i| cell_at(start.saturating_add(i))).collect();
            if r + 1 < k {
                cells[width - 1].flags.insert(Flags::WRAPLINE);
            }
            out.push(Row::from_vec(cells, width));
        }
        return;
    }
    let cut = min(st.l, shape.d);
    let mut pos = shape.boundary(st.h, r0, w);
    for r in r0..r1 {
        let last = r + 1 == k;
        let end = if last {
            pos.saturating_add(wl)
        } else {
            shape.next(pos, w)
        };
        let mut cells = Vec::with_capacity(width);
        let mut wpos = shape.written_pos(pos);
        let mut lead = shape.next_lead_x_after(pos);
        for x in pos..end {
            if Some(x) == lead {
                wpos = shape.written_pos(x);
                lead = shape.next_lead_x_after(x);
            }
            cells.push(if x < cut {
                cell_at(wpos)
            } else {
                Cell::default()
            });
            wpos = wpos.saturating_add(1);
        }
        if !last && cells.len() < width {
            // A written spacer that a widening kept keeps its attributes.
            let kept = if st.written {
                None
            } else {
                st.alive.contains(end).then_some(end)
            };
            let kept = kept.and_then(|x| shape.lead_at(x)).map(cell_at);
            cells.push(kept.unwrap_or_else(lead_spacer));
        }
        cells.resize_with(width, Cell::default);
        if !last {
            cells[width - 1].flags.insert(Flags::WRAPLINE);
        }
        out.push(Row::from_vec(cells, width));
        pos = end;
    }
}
