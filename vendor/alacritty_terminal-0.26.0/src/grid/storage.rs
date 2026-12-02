use std::cmp::{max, min};
use std::mem;
use std::mem::MaybeUninit;
use std::ops::{ControlFlow, Index, IndexMut, Range};

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::cold::codec::Caps;
use super::cold::store::{ColdStore, Stats, VIEW_MARGIN};
use super::{GridCell, Row};
use crate::index::Line;
use crate::term::cell::Cell;

/// Maximum number of buffered lines outside of the grid for performance optimization.
const MAX_CACHE_SIZE: usize = 1_000;

/// Size of a `Row` in machine words, which [`Storage::swap`] copies one at a time.
const ROW_WORDS: usize = 5;

/// A ring buffer for optimizing indexing and rotation.
///
/// The [`Storage::rotate`] and [`Storage::rotate_down`] functions are fast modular additions on
/// the internal [`zero`] field. As compared with [`slice::rotate_left`] which must rearrange items
/// in memory.
///
/// As a consequence, both [`Index`] and [`IndexMut`] are reimplemented for this type to account
/// for the zeroth element not always being at the start of the allocation.
///
/// Because certain [`Vec`] operations are no longer valid on this type, no [`Deref`]
/// implementation is provided. Anything from [`Vec`] that should be exposed must be done so
/// manually.
///
/// A grid of [`Cell`]s keeps the rest of its history in a [`ColdStore`]:
/// the ring then holds the screen and at most a fixed number of the newest
/// history rows (the hot ring), compacted as before, and each row that
/// leaves it goes to the store in the form it has. Lines are numbered as
/// before, cold rows above the hot ones. A grid without a store (other cell
/// types, and tests that switch it off) keeps every history row in the
/// ring.
///
/// [`slice::rotate_left`]: https://doc.rust-lang.org/std/primitive.slice.html#method.rotate_left
/// [`Deref`]: std::ops::Deref
/// [`zero`]: #structfield.zero
#[derive(Clone, Debug)]
pub struct Storage<T> {
    inner: Vec<Row<T>>,

    /// Starting point for the storage of rows.
    ///
    /// This value represents the starting line offset within the ring buffer. The value of this
    /// offset may be larger than the `len` itself, and will wrap around to the start to form the
    /// ring buffer. It represents the bottommost line of the terminal.
    zero: usize,

    /// Number of visible lines.
    visible_lines: usize,

    /// Total number of lines currently active in the terminal (scrollback + visible)
    ///
    /// Shrinking this length allows reducing the number of lines in the scrollback buffer without
    /// having to truncate the raw `inner` buffer.
    /// As long as `len` is bigger than `inner`, it is also possible to grow the scrollback buffer
    /// without any additional insertions.
    ///
    /// With a cold store this counts the ring's rows only.
    len: usize,

    /// The cold store, for a grid of [`Cell`]s; `None` keeps all history
    /// in the ring.
    cold: Option<Cold<T>>,
}

/// The hot ring's history rows at most, for a screen of `lines` lines.
#[inline]
pub fn hot_rows_for(lines: usize) -> usize {
    max(4 * lines, 256)
}

/// How grids made on this thread keep their history; tests and fuzzing
/// switch the cold store off, or give it a tiny hot ring and tiny caps.
#[cfg(any(test, feature = "fuzzing"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColdConfig {
    /// The hot ring's history rows at most; `None` for [`hot_rows_for`].
    pub hot: Option<usize>,
    pub caps: Caps,
}

#[cfg(any(test, feature = "fuzzing"))]
thread_local! {
    static COLD_CONFIG: std::cell::Cell<Option<ColdConfig>> = const {
        std::cell::Cell::new(Some(ColdConfig { hot: None, caps: Caps::PRODUCT }))
    };
}

/// Run `f` with grids made on this thread keeping history as `config` says
/// (`None`: all of it in the ring, as before the cold store).
#[cfg(any(test, feature = "fuzzing"))]
pub fn with_cold_config<R>(config: Option<ColdConfig>, f: impl FnOnce() -> R) -> R {
    let old = COLD_CONFIG.with(|c| c.replace(config));
    struct Restore(Option<ColdConfig>);
    impl Drop for Restore {
        fn drop(&mut self) {
            COLD_CONFIG.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(old);
    f()
}

/// Make grids on this thread keep all history in the ring, as before the
/// cold store, until the guard drops: for tests of that path.
#[cfg(test)]
pub(crate) fn legacy_grids() -> impl Drop {
    struct Restore(Option<ColdConfig>);
    impl Drop for Restore {
        fn drop(&mut self) {
            COLD_CONFIG.with(|c| c.set(self.0));
        }
    }
    Restore(COLD_CONFIG.with(|c| c.replace(None)))
}

/// The hot ring's bound and caps a new grid's store takes, or `None` for
/// no store.
#[inline]
fn cold_config() -> Option<(Option<usize>, Caps)> {
    #[cfg(any(test, feature = "fuzzing"))]
    {
        COLD_CONFIG.with(|c| c.get()).map(|c| (c.hot, c.caps))
    }
    #[cfg(not(any(test, feature = "fuzzing")))]
    {
        Some((None, Caps::PRODUCT))
    }
}

/// A grid's cold history: the store, made with the first row that goes
/// cold and dropped when history is cleared, and the conversions between
/// its rows and the grid's (only grids of [`Cell`]s have one, so these are
/// identities).
pub(crate) struct Cold<T> {
    pub(crate) store: Option<Box<ColdStore>>,
    caps: Caps,
    /// What stores dropped by a clear had done.
    past: Stats,
    /// The hot ring's history rows at most (`H`).
    pub(crate) hot_max: usize,
    /// A fixed `hot_max`, from a test configuration.
    fixed_hot: Option<usize>,
    /// Keep every hot row in the ring for now, past `hot_max`: a resize
    /// does, so that the rows it promoted stay hot until it is done.
    pub(crate) hold: bool,
    view: for<'a> fn(&'a Row<Cell>) -> &'a Row<T>,
    from_cold: fn(Row<Cell>) -> Row<T>,
    cells: for<'a> fn(&'a [T]) -> &'a [Cell],
}

impl<T> Clone for Cold<T> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            caps: self.caps,
            past: self.past,
            hot_max: self.hot_max,
            fixed_hot: self.fixed_hot,
            hold: self.hold,
            view: self.view,
            from_cold: self.from_cold,
            cells: self.cells,
        }
    }
}

impl<T> std::fmt::Debug for Cold<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cold")
            .field("store", &self.store)
            .field("hot_max", &self.hot_max)
            .finish_non_exhaustive()
    }
}

impl<T> Cold<T> {
    /// The store, made now if no row went cold yet.
    fn store_for(&mut self, columns: usize) -> &mut ColdStore {
        let caps = self.caps;
        self.store
            .get_or_insert_with(|| Box::new(ColdStore::new(columns, caps)))
    }
}

fn cold_view<T: GridCell>(row: &Row<Cell>) -> &Row<T> {
    T::cold_row_ref(row).expect("only grids of cells keep cold rows")
}

fn from_cold<T: GridCell>(row: Row<Cell>) -> Row<T> {
    T::from_cold_row(row).expect("only grids of cells keep cold rows")
}

fn cold_cells<T: GridCell>(cells: &[T]) -> &[Cell] {
    T::cold_cells(cells).expect("only grids of cells keep cold rows")
}

impl<T: PartialEq> PartialEq for Storage<T> {
    fn eq(&self, other: &Self) -> bool {
        if self.cold.is_some() || other.cold.is_some() {
            // Compare what the rows hold, wherever they are kept, without
            // filling the bounded indexing arena.
            if self.len() != other.len() || self.visible_lines != other.visible_lines {
                return false;
            }
            let top = self.visible_lines as i32 - self.len() as i32;
            return (top..self.visible_lines as i32).all(|line| {
                let line = Line(line);
                self.with_row_ref(line, |a| other.with_row_ref(line, |b| a == b))
            });
        }

        // Both storage buffers need to be truncated and zeroed.
        assert_eq!(self.zero, 0);
        assert_eq!(other.zero, 0);

        self.inner == other.inner && self.len == other.len
    }
}

/// The serialized form is the ring's: a grid with a cold store writes its
/// cold rows rebuilt at the current width after the hot ones, so the form
/// is what a grid without one writes. Reading it back gives a grid that
/// keeps all of its history in the ring.
#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawStorage<T> {
    inner: Vec<Row<T>>,
    zero: usize,
    visible_lines: usize,
    len: usize,
}

#[cfg(feature = "serde")]
impl<T: Serialize> Serialize for Storage<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeSeq, SerializeStruct};

        let Some(cold) = self.cold.as_ref().filter(|c| c.store.is_some()) else {
            let mut raw = serializer.serialize_struct("RawStorage", 4)?;
            raw.serialize_field("inner", &self.inner)?;
            raw.serialize_field("zero", &self.zero)?;
            raw.serialize_field("visible_lines", &self.visible_lines)?;
            raw.serialize_field("len", &self.len)?;
            return raw.end();
        };

        /// Ring rows from the bottom up, then cold rows from the newest.
        struct Rows<'a, T>(&'a Storage<T>, &'a Cold<T>);

        impl<T: Serialize> Serialize for Rows<'_, T> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let Rows(storage, cold) = self;
                let mut seq = serializer.serialize_seq(Some(storage.len()))?;
                let bottom = storage.visible_lines as i32;
                for line in (bottom - storage.len as i32..bottom).rev() {
                    seq.serialize_element(&storage[Line(line)])?;
                }
                let store = cold.store.as_deref().expect("a cold store");
                let mut result = Ok(());
                let _ = store.visit(store.base()..store.end(), true, |_, row| {
                    match seq.serialize_element(&(cold.from_cold)(row.clone())) {
                        Ok(()) => std::ops::ControlFlow::Continue(()),
                        Err(err) => {
                            result = Err(err);
                            std::ops::ControlFlow::Break(())
                        }
                    }
                });
                result?;
                seq.end()
            }
        }

        let mut raw = serializer.serialize_struct("RawStorage", 4)?;
        raw.serialize_field("inner", &Rows(self, cold))?;
        raw.serialize_field("zero", &0usize)?;
        raw.serialize_field("visible_lines", &self.visible_lines)?;
        raw.serialize_field("len", &self.len())?;
        raw.end()
    }
}

#[cfg(feature = "serde")]
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Storage<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let RawStorage {
            inner,
            zero,
            visible_lines,
            len,
        } = RawStorage::deserialize(deserializer)?;
        Ok(Storage {
            inner,
            zero,
            visible_lines,
            len,
            cold: None,
        })
    }
}

impl<T> Storage<T> {
    #[inline]
    pub fn with_capacity(visible_lines: usize, columns: usize) -> Storage<T>
    where
        T: Default,
    {
        // Initialize visible lines; the scrollback buffer is initialized dynamically.
        let mut inner = Vec::with_capacity(visible_lines);
        inner.resize_with(visible_lines, || Row::new(columns));

        Storage {
            inner,
            zero: 0,
            visible_lines,
            len: visible_lines,
            cold: None,
        }
    }

    /// Keep history beyond the hot ring in a cold store, if `T` can and
    /// this thread's configuration says so. Only a new storage switches.
    pub(crate) fn enable_cold(&mut self, columns: usize)
    where
        T: GridCell,
    {
        if !T::COLD || self.len != self.visible_lines {
            return;
        }
        let Some((fixed_hot, caps)) = cold_config() else {
            return;
        };
        // The codec holds rows of at most `MAX_WIDTH` cells; wider grids
        // keep their history in the ring.
        if columns > super::cold::codec::MAX_WIDTH {
            return;
        }
        self.cold = Some(Cold {
            store: None,
            caps,
            past: Stats::default(),
            hot_max: fixed_hot.unwrap_or_else(|| hot_rows_for(self.visible_lines)),
            fixed_hot,
            hold: false,
            view: cold_view::<T>,
            from_cold: from_cold::<T>,
            cells: cold_cells::<T>,
        });
    }

    /// Increase the number of lines in the buffer.
    #[inline]
    pub fn grow_visible_lines(&mut self, next: usize)
    where
        T: Default,
    {
        // Number of lines the buffer needs to grow.
        let additional_lines = next - self.visible_lines;

        let columns = self[Line(0)].len();
        self.initialize(additional_lines, columns);

        // Update visible lines.
        self.visible_lines = next;
    }

    /// Decrease the number of lines in the buffer.
    #[inline]
    pub fn shrink_visible_lines(&mut self, next: usize) {
        // Shrink the size without removing any lines.
        let shrinkage = self.visible_lines - next;
        self.shrink_lines(shrinkage);

        // Update visible lines.
        self.visible_lines = next;
    }

    /// Shrink the number of lines in the buffer.
    #[inline]
    pub fn shrink_lines(&mut self, shrinkage: usize) {
        self.len -= shrinkage;

        // Free memory.
        if self.inner.len() > self.len + MAX_CACHE_SIZE {
            self.truncate();
        }
    }

    /// Truncate the invisible elements from the raw buffer.
    #[inline]
    pub fn truncate(&mut self) {
        self.rezero();

        self.inner.truncate(self.len);
    }

    /// Dynamically grow the storage buffer at runtime.
    #[inline]
    pub fn initialize(&mut self, additional_rows: usize, columns: usize)
    where
        T: Default,
    {
        if self.len + additional_rows > self.inner.len() {
            self.rezero();

            // New rows store one blank cell until they are used. Writing to
            // a row stores its full width first.
            let realloc_size = self.inner.len() + max(additional_rows, MAX_CACHE_SIZE);
            self.inner
                .resize_with(realloc_size, || Row::new_compact(columns));
        }

        self.len += additional_rows;
    }

    /// Grow history by `additional_rows`, reserving rows geometrically (an
    /// eighth of the buffer, at most up to `max_len`). Each reservation
    /// rotates the whole ring once, so filling a history of N rows rotates it
    /// O(log N) times instead of N / MAX_CACHE_SIZE times.
    #[inline]
    pub fn initialize_history(&mut self, additional_rows: usize, columns: usize, max_len: usize)
    where
        T: Default,
    {
        if self.len + additional_rows > self.inner.len() {
            self.rezero();

            let needed = self.len + additional_rows;
            let step = max(additional_rows, max(MAX_CACHE_SIZE, self.inner.len() / 8));
            let realloc_size = min(self.inner.len() + step, max(max_len, needed)).max(needed);
            self.inner
                .resize_with(realloc_size, || Row::new_compact(columns));
        }

        self.len += additional_rows;
    }

    /// Rows of the whole buffer: the screen and all history, cold rows
    /// included.
    #[inline]
    pub fn len(&self) -> usize {
        self.len + self.cold_rows()
    }

    /// Every row the ring buffer holds, hidden ones included, in buffer
    /// order; for tests that account for what rows keep alive.
    #[cfg(test)]
    pub(crate) fn buffer_rows(&self) -> &[Row<T>] {
        &self.inner
    }

    /// Rows in the ring: the screen and the hot history rows.
    #[inline]
    pub(crate) fn ring_len(&self) -> usize {
        self.len
    }

    /// History rows in the ring.
    #[inline]
    pub(crate) fn hot_rows(&self) -> usize {
        self.len - self.visible_lines
    }

    /// History rows in the cold store.
    #[inline]
    pub(crate) fn cold_rows(&self) -> usize {
        self.cold().map_or(0, |store| store.rows() as usize)
    }

    /// Whether this storage keeps a cold store.
    #[inline]
    pub(crate) fn is_cold(&self) -> bool {
        self.cold.is_some()
    }

    #[inline]
    pub(crate) fn cold(&self) -> Option<&ColdStore> {
        self.cold.as_ref()?.store.as_deref()
    }

    /// The cold store, for a change; the rows indexing built go.
    #[inline]
    pub(crate) fn cold_mut(&mut self) -> Option<&mut ColdStore> {
        let store = self.cold.as_mut()?.store.as_deref_mut()?;
        store.clear_arena();
        Some(store)
    }

    /// Drop the cold store with every cold row; the next row that goes cold
    /// makes a new one.
    pub(crate) fn drop_cold_store(&mut self) {
        if let Some(cold) = self.cold.as_mut()
            && let Some(store) = cold.store.take()
        {
            cold.past.add(&store.stats());
        }
    }

    /// Promote every cold row back into the ring and keep all history in the
    /// ring from now on (for widths past the codec's [`MAX_WIDTH`]).
    pub(crate) fn disable_cold(&mut self) {
        while self.promote_record() {}
        self.cold = None;
    }

    /// What this storage's cold stores have done, dropped ones included.
    pub(crate) fn cold_stats(&self) -> Stats {
        let Some(cold) = self.cold.as_ref() else {
            return Stats::default();
        };
        let mut stats = cold.past;
        if let Some(store) = cold.store.as_deref() {
            stats.add(&store.stats());
        }
        stats
    }

    /// The hot ring's bound, if this storage keeps a cold store.
    #[inline]
    pub(crate) fn hot_max(&self) -> Option<usize> {
        self.cold.as_ref().map(|c| c.hot_max)
    }

    /// Keep every hot row in the ring until [`Storage::settle_hot`], or
    /// stop.
    pub(crate) fn hold_hot(&mut self, hold: bool) {
        if let Some(cold) = self.cold.as_mut() {
            cold.hold = hold;
        }
    }

    /// Fit the hot ring's bound to a screen of `lines` lines.
    pub(crate) fn set_hot_max_for(&mut self, lines: usize) {
        if let Some(cold) = self.cold.as_mut() {
            cold.hot_max = cold.fixed_hot.unwrap_or_else(|| hot_rows_for(lines));
        }
    }

    /// The topmost line in the ring: lines above it are cold.
    #[inline]
    pub(crate) fn ring_top(&self) -> i32 {
        self.visible_lines as i32 - self.len as i32
    }

    /// Call `f` with row `line` from the ring or cold store, without touching
    /// the bounded indexing arena.
    fn with_row_ref<R>(&self, line: Line, f: impl FnOnce(&Row<T>) -> R) -> R {
        if self.is_cold_line(line)
            && let Some(cold) = self.cold.as_ref()
            && let Some(store) = cold.store.as_deref()
        {
            let id = self.cold_id(line);
            if let Some(row) = store.window_row(id) {
                return f((cold.view)(row));
            }
            let mut f = Some(f);
            let mut out = None;
            let _ = store.visit(id..id + 1, false, |_, row| {
                out = f.take().map(|call| call((cold.view)(row)));
                ControlFlow::<()>::Break(())
            });
            return out.unwrap_or_else(|| f.take().unwrap()((cold.view)(&store.row(id))));
        }
        let index = self.compute_index(line);
        f(&self.inner[index])
    }

    /// Call `f` with cold row `line`, rebuilt for the call.
    pub(crate) fn with_cold_row<R>(&self, line: Line, f: impl FnOnce(&Row<T>) -> R) -> R {
        let cold = self.cold.as_ref().expect("a cold row without a cold store");
        let store = cold
            .store
            .as_deref()
            .expect("a cold row without a cold store");
        let id = self.cold_id(line);
        match store.window_row(id) {
            Some(row) => f((cold.view)(row)),
            None => f((cold.view)(&store.row(id))),
        }
    }

    /// Call `f` with each cold row of `lines` (all above the ring) in order,
    /// from the bottom when `rev`, until it breaks.
    pub(crate) fn visit_cold<B>(
        &self,
        lines: Range<i32>,
        rev: bool,
        mut f: impl FnMut(Line, &Row<T>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let Some(cold) = self.cold.as_ref() else {
            return ControlFlow::Continue(());
        };
        let Some(store) = cold.store.as_deref() else {
            return ControlFlow::Continue(());
        };
        let start = self.cold_id(Line(lines.start));
        let end = self.cold_id(Line(lines.end));
        let shift = lines.start as i64 - start as i64;
        store.visit(start..end, rev, |id, row| {
            f(Line((id as i64 + shift) as i32), (cold.view)(row))
        })
    }

    /// How cold row `line` ends.
    pub(crate) fn cold_row_end(&self, line: Line) -> super::RowEnd {
        self.cold()
            .map_or_else(Default::default, |store| store.row_end(self.cold_id(line)))
    }

    /// [`Row::occupied`] of cold row `line`.
    pub(crate) fn cold_row_occupied(&self, line: Line) -> crate::index::Column {
        self.cold().map_or(crate::index::Column(0), |store| {
            store.row_occupied(self.cold_id(line))
        })
    }

    /// [`Row::is_clear`] of cold row `line`.
    pub(crate) fn cold_row_is_clear(&self, line: Line) -> bool {
        self.cold()
            .is_none_or(|store| store.row_is_clear(self.cold_id(line)))
    }

    /// Whether `line` is a cold row (or past the oldest one).
    #[inline]
    pub(crate) fn is_cold_line(&self, line: Line) -> bool {
        (line.0 as i64) < self.visible_lines as i64 - self.len as i64
    }

    /// The id of row `line` in the cold store's numbering: a cold row's
    /// own, and for a ring row the id it takes when it leaves the ring, if
    /// nothing else changes first.
    #[inline]
    pub(crate) fn cold_id(&self, line: Line) -> u64 {
        let end = self.cold().map_or(0, ColdStore::end) as i64;
        let hot = self.len as i64 - self.visible_lines as i64;
        (end + hot + line.0 as i64).max(0) as u64
    }

    /// Hold the cold rows near a view `display_offset` rows up from the
    /// bottom, `VIEW_MARGIN` rows past each side, in the view window.
    pub(crate) fn update_view(&mut self, display_offset: usize) {
        if self.cold().is_none() {
            return;
        }
        let top = Line(-(display_offset as i32) - VIEW_MARGIN as i32);
        let bottom = Line(self.visible_lines as i32 - display_offset as i32 + VIEW_MARGIN as i32);
        let want = self.cold_id(top)..self.cold_id(bottom);
        if let Some(store) = self.cold_mut() {
            store.set_view(want);
        }
    }

    /// Prepare the ring for a scroll of the whole screen by `n` rows, in a
    /// storage with a cold store: history must hold `min(history + n,
    /// max_history)` rows once the rotation that follows is done. The
    /// oldest rows past that are evicted (cold rows first), the oldest past
    /// the hot ring's bound move to the cold store, and the `n` rows the
    /// rotation brings to the bottom are free. Returns the rows evicted.
    pub(crate) fn prepare_scroll_cold(
        &mut self,
        n: usize,
        max_history: usize,
        columns: usize,
    ) -> usize
    where
        T: GridCell + Default,
    {
        let lines = self.visible_lines;
        let hot = self.len - lines;
        let Some(cold) = self.cold.as_mut() else {
            return 0;
        };
        let cold_rows = cold
            .store
            .as_deref()
            .map_or(0, |store| store.rows() as usize);
        let history = hot + cold_rows;
        let target = min(history + n, max_history);
        let evict = history + n - target;
        let from_cold = min(evict, cold_rows);
        if let Some(store) = cold.store.as_deref_mut() {
            store.clear_arena();
            store.evict_front(from_cold as u64);
        }
        let from_hot = min(evict - from_cold, hot);
        let direct = evict - from_cold - from_hot;
        let hot_after = hot - from_hot + (n - direct);
        let migrate = if cold.hold {
            0
        } else {
            hot_after.saturating_sub(cold.hot_max)
        };
        // The ring's top rows that leave: the evicted ones, then the ones
        // that go cold, oldest first.
        let top = self.len - from_hot - direct;
        debug_assert!(top >= migrate, "moving rows that are not in the ring");
        let migrate = min(migrate, top);
        let free_from = top - migrate;
        if migrate > 0 {
            let len = self.inner.len();
            let to_cells = cold.cells;
            let store = cold.store_for(columns);
            for position in (free_from..top).rev() {
                let mut index = self.zero + position;
                if index >= len {
                    index -= len;
                }
                let row = &self.inner[index];
                store.push_row(to_cells(row.stored()), row.occ);
            }
        }
        let new_len = free_from + n;
        if new_len > self.inner.len() {
            self.rezero();
            self.inner
                .resize_with(new_len, || Row::new_compact(columns));
        }
        // Rows that leave but that the rotation does not reuse stay hidden
        // above the ring; drop what they hold now, as the rotation would.
        let wrap_from = self.inner.len() - n;
        for position in free_from..min(self.len, wrap_from) {
            let index = (self.zero + position) % self.inner.len();
            let row = &mut self.inner[index];
            if row.len() != columns || row.occ != 0 {
                *row = Row::new_compact(columns);
            }
        }
        self.len = new_len;
        evict
    }

    /// Move the oldest hot rows past the hot ring's bound to the cold store.
    pub(crate) fn settle_hot(&mut self, columns: usize)
    where
        T: GridCell + Default,
    {
        let hot = self.hot_rows();
        let Some(cold) = self.cold.as_mut() else {
            return;
        };
        let migrate = hot.saturating_sub(cold.hot_max);
        if migrate == 0 {
            return;
        }
        let to_cells = cold.cells;
        let store = cold.store_for(columns);
        store.clear_arena();
        let len = self.inner.len();
        for position in (self.len - migrate..self.len).rev() {
            let index = (self.zero + position) % len;
            let row = &mut self.inner[index];
            store.push_row(to_cells(row.stored()), row.occ);
            *row = Row::new_compact(columns);
        }
        self.len -= migrate;
    }

    /// Put `rows`, oldest first, above the oldest hot row: rows promoted
    /// from the cold store.
    pub(crate) fn push_top(&mut self, rows: Vec<Row<Cell>>) {
        let Some(cold) = self.cold.as_ref() else {
            return;
        };
        let from_cold = cold.from_cold;
        self.rezero();
        for row in rows.into_iter().rev() {
            let row = from_cold(row);
            if self.len < self.inner.len() {
                self.inner[self.len] = row;
            } else {
                self.inner.push(row);
            }
            self.len += 1;
        }
    }

    /// Promote the newest `rows` cold rows into the ring (cutting a line if
    /// that is where they end).
    pub(crate) fn promote_rows(&mut self, rows: usize) {
        let Some(store) = self.cold_mut() else {
            return;
        };
        let rows = store.pop_back_rows(rows as u64);
        if !rows.is_empty() {
            self.push_top(rows);
        }
    }

    /// Promote the newest cold record into the ring; false when the store
    /// is empty.
    pub(crate) fn promote_record(&mut self) -> bool {
        let Some(store) = self.cold_mut() else {
            return false;
        };
        match store.pop_back_record() {
            Some(rows) => {
                self.push_top(rows);
                true
            }
            None => false,
        }
    }

    /// Swap implementation for Row<T>.
    ///
    /// Exploits the known size of Row<T> to produce a slightly more efficient
    /// swap than going through slice::swap.
    ///
    /// The default implementation from swap generates 8 movups and 4 movaps
    /// instructions. This implementation achieves the swap in only 8 movups
    /// instructions.
    pub fn swap(&mut self, a: Line, b: Line) {
        const { assert!(mem::size_of::<Row<T>>() == mem::size_of::<usize>() * ROW_WORDS) };

        let a = self.compute_index(a);
        let b = self.compute_index(b);

        unsafe {
            // Cast to a qword array to opt out of copy restrictions and avoid
            // drop hazards. Byte array is no good here since for whatever
            // reason LLVM won't optimized it.
            let a_ptr = self.inner.as_mut_ptr().add(a) as *mut MaybeUninit<usize>;
            let b_ptr = self.inner.as_mut_ptr().add(b) as *mut MaybeUninit<usize>;

            // Copy 1 qword at a time.
            //
            // The optimizer unrolls this loop and vectorizes it.
            let mut tmp: MaybeUninit<usize>;
            for i in 0..ROW_WORDS as isize {
                tmp = *a_ptr.offset(i);
                *a_ptr.offset(i) = *b_ptr.offset(i);
                *b_ptr.offset(i) = tmp;
            }
        }
    }

    /// Mutable access to two different rows at once.
    #[inline]
    pub fn pair_mut(&mut self, a: Line, b: Line) -> (&mut Row<T>, &mut Row<T>) {
        let a = self.compute_index(a);
        let b = self.compute_index(b);
        assert_ne!(a, b, "a row cannot pair with itself");
        if a < b {
            let (low, high) = self.inner.split_at_mut(b);
            (&mut low[a], &mut high[0])
        } else {
            let (low, high) = self.inner.split_at_mut(a);
            (&mut high[0], &mut low[b])
        }
    }

    /// Rotate the grid, moving all lines up/down in history.
    #[inline]
    pub fn rotate(&mut self, count: isize) {
        debug_assert!(count.unsigned_abs() <= self.inner.len());

        let len = self.inner.len();
        self.zero = (self.zero as isize + count + len as isize) as usize % len;
    }

    /// Rotate the visible lines in `lines` by `positions` as one slice move.
    ///
    /// With `up`, line `i` takes line `i + positions` and the top rows wrap to
    /// the bottom; otherwise line `i` takes line `i - positions` and the bottom
    /// rows wrap to the top. That is what a region scroll's row-by-row swaps
    /// do, but one `memmove` instead of a wrapped index per row.
    ///
    /// Returns `false`, changing nothing, when the rows wrap around the end of
    /// the ring buffer; the caller then swaps row by row.
    #[inline]
    pub fn rotate_lines(&mut self, lines: Range<Line>, positions: usize, up: bool) -> bool {
        if lines.start >= lines.end {
            return true;
        }
        debug_assert!(positions <= (lines.end - lines.start).0 as usize);

        // Visible lines are stored bottom first, so the range runs from the
        // row of `lines.end - 1` up to the row of `lines.start`.
        let first = self.compute_index(lines.end - 1);
        let last = self.compute_index(lines.start);
        if first > last {
            return false;
        }
        let rows = &mut self.inner[first..=last];
        if up {
            rows.rotate_right(positions);
        } else {
            rows.rotate_left(positions);
        }
        true
    }

    /// Move the ring to start at index 0 when the rows of `lines` wrap around
    /// the end of the buffer, so [`Storage::rotate_lines`] can move them.
    ///
    /// Region scrolls do not move the ring, so the rows stay contiguous for
    /// every later scroll of the same region. Moving every row costs more than
    /// swapping the region once, so this does nothing when the buffer is more
    /// than four times as long as the region, as with a long scrollback.
    #[inline]
    pub fn unwrap_lines(&mut self, lines: &Range<Line>) {
        if lines.start >= lines.end {
            return;
        }
        let count = (lines.end - lines.start).0 as usize;
        let wraps = self.compute_index(lines.end - 1) > self.compute_index(lines.start);
        if wraps && self.inner.len() <= 4 * count {
            self.rezero();
        }
    }

    /// Rotate all existing lines down in history.
    ///
    /// This is a faster, specialized version of [`rotate_left`].
    ///
    /// [`rotate_left`]: https://doc.rust-lang.org/std/vec/struct.Vec.html#method.rotate_left
    #[inline]
    pub fn rotate_down(&mut self, count: usize) {
        self.zero = (self.zero + count) % self.inner.len();
    }

    /// Update the raw storage buffer.
    #[inline]
    pub fn replace_inner(&mut self, vec: Vec<Row<T>>) {
        self.len = vec.len();
        self.inner = vec;
        self.zero = 0;
    }

    /// Remove all rows from storage.
    #[inline]
    pub fn take_all(&mut self) -> Vec<Row<T>> {
        self.truncate();

        let mut buffer = Vec::new();

        mem::swap(&mut buffer, &mut self.inner);
        self.len = 0;

        buffer
    }

    /// Compute actual index in underlying storage given the requested index.
    #[inline]
    fn compute_index(&self, requested: Line) -> usize {
        debug_assert!(requested.0 < self.visible_lines as i32);

        let positive = -(requested - self.visible_lines).0 as usize - 1;

        debug_assert!(positive < self.len);

        let zeroed = self.zero + positive;

        // Use if/else instead of remainder here to improve performance.
        //
        // Requires `zeroed` to be smaller than `self.inner.len() * 2`,
        // but both `self.zero` and `requested` are always smaller than `self.inner.len()`.
        if zeroed >= self.inner.len() {
            zeroed - self.inner.len()
        } else {
            zeroed
        }
    }

    /// Rotate the ringbuffer to reset `self.zero` back to index `0`.
    #[inline]
    fn rezero(&mut self) {
        if self.zero == 0 {
            return;
        }

        self.inner.rotate_left(self.zero);
        self.zero = 0;
    }
}

impl<T> Storage<T> {
    /// A cold row by line, from the view window or the arena.
    #[cold]
    #[inline(never)]
    fn cold_index<'a>(&'a self, cold: &'a Cold<T>, line: Line) -> &'a Row<T> {
        let store = cold
            .store
            .as_deref()
            .expect("a cold row without a cold store");
        (cold.view)(store.index_row(self.cold_id(line), self.visible_lines + 2 * VIEW_MARGIN))
    }

    /// Writing a cold row never happens while promotion keeps every row the
    /// engine writes hot; if it did, the rows down to it come back first.
    #[cold]
    #[inline(never)]
    fn promote_to(&mut self, line: Line) {
        debug_assert!(false, "a write to cold row {line:?}");
        while self.is_cold_line(line) && self.promote_record() {}
    }
}

impl<T> Index<Line> for Storage<T> {
    type Output = Row<T>;

    #[inline]
    fn index(&self, index: Line) -> &Self::Output {
        if self.is_cold_line(index)
            && let Some(cold) = self.cold.as_ref()
            && cold.store.is_some()
        {
            return self.cold_index(cold, index);
        }
        let index = self.compute_index(index);
        &self.inner[index]
    }
}

impl<T> IndexMut<Line> for Storage<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Self::Output {
        if self.is_cold_line(index) && self.cold().is_some() {
            self.promote_to(index);
        }
        let index = self.compute_index(index);
        &mut self.inner[index]
    }
}

#[cfg(test)]
mod tests {
    use crate::grid::GridCell;
    use crate::grid::row::Row;
    use crate::grid::storage::{MAX_CACHE_SIZE, Storage};
    use crate::index::{Column, Line};
    use crate::term::cell::Flags;

    impl GridCell for char {
        fn is_empty(&self) -> bool {
            *self == ' ' || *self == '\t'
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
    fn with_capacity() {
        let storage = Storage::<char>::with_capacity(3, 1);

        assert_eq!(storage.inner.len(), 3);
        assert_eq!(storage.len, 3);
        assert_eq!(storage.zero, 0);
        assert_eq!(storage.visible_lines, 3);
    }

    #[test]
    fn indexing() {
        let mut storage = Storage::<char>::with_capacity(3, 1);

        storage[Line(0)] = filled_row('0');
        storage[Line(1)] = filled_row('1');
        storage[Line(2)] = filled_row('2');

        storage.zero += 1;

        assert_eq!(storage[Line(0)], filled_row('2'));
        assert_eq!(storage[Line(1)], filled_row('0'));
        assert_eq!(storage[Line(2)], filled_row('1'));
    }

    #[test]
    #[should_panic]
    #[cfg(debug_assertions)]
    fn indexing_above_inner_len() {
        let storage = Storage::<char>::with_capacity(1, 1);
        let _ = &storage[Line(-1)];
    }

    #[test]
    fn rotate() {
        let mut storage = Storage::<char>::with_capacity(3, 1);
        storage.rotate(2);
        assert_eq!(storage.zero, 2);
        storage.shrink_lines(2);
        assert_eq!(storage.len, 1);
        assert_eq!(storage.inner.len(), 3);
        assert_eq!(storage.zero, 2);
    }

    /// Grow the buffer one line at the end of the buffer.
    ///
    /// Before:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    ///   3: \0
    ///   ...
    ///   MAX_CACHE_SIZE: \0
    #[test]
    fn grow_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 3,
            len: 3,
            cold: None,
        };

        // Grow buffer.
        storage.grow_visible_lines(4);

        // Make sure the result is correct.
        let mut expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 4,
            len: 4,
            cold: None,
        };
        expected
            .inner
            .append(&mut vec![filled_row('\0'); MAX_CACHE_SIZE]);

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Grow the buffer one line at the start of the buffer.
    ///
    /// Before:
    ///   0: -
    ///   1: 0 <- Zero
    ///   2: 1
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: -
    ///   3: \0
    ///   ...
    ///   MAX_CACHE_SIZE: \0
    #[test]
    fn grow_before_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('-'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 3,
            len: 3,
            cold: None,
        };

        // Grow buffer.
        storage.grow_visible_lines(4);

        // Make sure the result is correct.
        let mut expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('-')],
            zero: 0,
            visible_lines: 4,
            len: 4,
            cold: None,
        };
        expected
            .inner
            .append(&mut vec![filled_row('\0'); MAX_CACHE_SIZE]);

        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer one line at the start of the buffer.
    ///
    /// Before:
    ///   0: 2
    ///   1: 0 <- Zero
    ///   2: 1
    /// After:
    ///   0: 2 <- Hidden
    ///   0: 0 <- Zero
    ///   1: 1
    #[test]
    fn shrink_before_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('2'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 3,
            len: 3,
            cold: None,
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('2'), filled_row('0'), filled_row('1')],
            zero: 1,
            visible_lines: 2,
            len: 2,
            cold: None,
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer one line at the end of the buffer.
    ///
    /// Before:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: 2
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    ///   2: 2 <- Hidden
    #[test]
    fn shrink_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('2')],
            zero: 0,
            visible_lines: 3,
            len: 3,
            cold: None,
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1'), filled_row('2')],
            zero: 0,
            visible_lines: 2,
            len: 2,
            cold: None,
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Shrink the buffer at the start and end of the buffer.
    ///
    /// Before:
    ///   0: 4
    ///   1: 5
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3
    /// After:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2 <- Hidden
    ///   5: 3 <- Hidden
    #[test]
    fn shrink_before_and_after_zero() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 6,
            len: 6,
            cold: None,
        };

        // Shrink buffer.
        storage.shrink_visible_lines(2);

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 2,
            len: 2,
            cold: None,
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Check that when truncating all hidden lines are removed from the raw buffer.
    ///
    /// Before:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2 <- Hidden
    ///   5: 3 <- Hidden
    /// After:
    ///   0: 0 <- Zero
    ///   1: 1
    #[test]
    fn truncate_invisible_lines() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 1,
            len: 2,
            cold: None,
        };

        // Truncate buffer.
        storage.truncate();

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1')],
            zero: 0,
            visible_lines: 1,
            len: 2,
            cold: None,
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// Truncate buffer only at the beginning.
    ///
    /// Before:
    ///   0: 1
    ///   1: 2 <- Hidden
    ///   2: 0 <- Zero
    /// After:
    ///   0: 1
    ///   0: 0 <- Zero
    #[test]
    fn truncate_invisible_lines_beginning() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('1'), filled_row('2'), filled_row('0')],
            zero: 2,
            visible_lines: 1,
            len: 2,
            cold: None,
        };

        // Truncate buffer.
        storage.truncate();

        // Make sure the result is correct.
        let expected = Storage {
            inner: vec![filled_row('0'), filled_row('1')],
            zero: 0,
            visible_lines: 1,
            len: 2,
            cold: None,
        };
        assert_eq!(storage.visible_lines, expected.visible_lines);
        assert_eq!(storage.inner, expected.inner);
        assert_eq!(storage.zero, expected.zero);
        assert_eq!(storage.len, expected.len);
    }

    /// First shrink the buffer and then grow it again.
    ///
    /// Before:
    ///   0: 4
    ///   1: 5
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3
    /// After Shrinking:
    ///   0: 4 <- Hidden
    ///   1: 5 <- Hidden
    ///   2: 0 <- Zero
    ///   3: 1
    ///   4: 2
    ///   5: 3 <- Hidden
    /// After Growing:
    ///   0: 4
    ///   1: 5
    ///   2: -
    ///   3: 0 <- Zero
    ///   4: 1
    ///   5: 2
    ///   6: 3
    #[test]
    fn shrink_then_grow() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 6,
            cold: None,
        };

        // Shrink buffer.
        storage.shrink_lines(3);

        // Make sure the result after shrinking is correct.
        let shrinking_expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 3,
            cold: None,
        };
        assert_eq!(storage.inner, shrinking_expected.inner);
        assert_eq!(storage.zero, shrinking_expected.zero);
        assert_eq!(storage.len, shrinking_expected.len);

        // Grow buffer.
        storage.initialize(1, 1);

        // Make sure the previously freed elements are reused.
        let growing_expected = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 4,
            cold: None,
        };

        assert_eq!(storage.inner, growing_expected.inner);
        assert_eq!(storage.zero, growing_expected.zero);
        assert_eq!(storage.len, growing_expected.len);
    }

    #[test]
    fn initialize() {
        // Setup storage area.
        let mut storage: Storage<char> = Storage {
            inner: vec![
                filled_row('4'),
                filled_row('5'),
                filled_row('0'),
                filled_row('1'),
                filled_row('2'),
                filled_row('3'),
            ],
            zero: 2,
            visible_lines: 0,
            len: 6,
            cold: None,
        };

        // Initialize additional lines.
        let init_size = 3;
        storage.initialize(init_size, 1);

        // Generate expected grid.
        let mut expected_inner = vec![
            filled_row('0'),
            filled_row('1'),
            filled_row('2'),
            filled_row('3'),
            filled_row('4'),
            filled_row('5'),
        ];
        let expected_init_size = std::cmp::max(init_size, MAX_CACHE_SIZE);
        expected_inner.append(&mut vec![filled_row('\0'); expected_init_size]);
        let expected_storage = Storage {
            inner: expected_inner,
            zero: 0,
            visible_lines: 0,
            len: 9,
            cold: None,
        };

        assert_eq!(storage.len, expected_storage.len);
        assert_eq!(storage.zero, expected_storage.zero);
        assert_eq!(storage.inner, expected_storage.inner);
    }

    #[test]
    fn rotate_wrap_zero() {
        let mut storage: Storage<char> = Storage {
            inner: vec![filled_row('-'), filled_row('-'), filled_row('-')],
            zero: 2,
            visible_lines: 0,
            len: 3,
            cold: None,
        };

        storage.rotate(2);

        assert!(storage.zero < storage.inner.len());
    }

    fn filled_row(content: char) -> Row<char> {
        let mut row = Row::new(1);
        row[Column(0)] = content;
        row
    }
    /// Growing a history one row at a time, as `Grid::scroll_up` does, rezeroes
    /// (rotates) the whole ring each time it reserves rows. Reserving an eighth
    /// of the buffer keeps that to O(log N) reservations: 200,000 rows took 200
    /// with `initialize`'s fixed `MAX_CACHE_SIZE` step.
    #[test]
    fn initialize_history_reserves_geometrically() {
        let lines = 24;
        let rows = 200_000;
        let max_len = rows + lines;
        let mut storage = Storage::<char>::with_capacity(lines, 1);
        let mut reservations = 0;
        for _ in 0..rows {
            storage.rotate(1);
            let before = storage.inner.len();
            storage.initialize_history(1, 1, max_len);
            if storage.inner.len() != before {
                reservations += 1;
            }
        }

        assert_eq!(storage.len, max_len);
        assert!(
            reservations <= 64,
            "{reservations} reservations for {rows} rows"
        );
        assert!(
            storage.inner.len() <= max_len,
            "reserved past the history limit"
        );

        // The last reservation stops at the limit, and a full history reserves nothing.
        let full = storage.inner.len();
        storage.initialize_history(0, 1, max_len);
        assert_eq!(storage.inner.len(), full);
    }

    /// A reservation never ends short of the rows asked for, even past `max_len`.
    #[test]
    fn initialize_history_covers_the_request() {
        let mut storage = Storage::<char>::with_capacity(3, 1);
        storage.initialize_history(5_000, 1, 10);

        assert_eq!(storage.len, 5_003);
        assert!(storage.inner.len() >= 5_003);
    }
}
