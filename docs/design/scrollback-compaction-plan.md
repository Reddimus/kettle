# Compact scrollback storage: implementation plan

Status: historical implementation plan for
[scrollback-compaction.md](scrollback-compaction.md) (revision 2, 2026-12-01).
Milestones M0 through M8a are complete for 6.0.0; the deferred follow-up items
(resident-byte `scrollback-bytes` accounting, off-lock cold-text search,
whole-line copy fast path, compressed link strings, and re-encoding rewrapped
irregular lines) remain future work. The milestone specifications below are
retained for historical reference.

Updated 2026-12-01 for the review of revision 2:

- row-suffix promotion and the open-line carry (M3, M5, M6);
- 64-bit line numbers and the layout cap (M3);
- the view window's memory bound, and the hot ring keeping today's
  compaction (M5);
- the resize ceilings (M6, M8a).

Each section below is a self-contained
specification for one milestone. An agent implementing a milestone needs this
file, the design document, the repository rules in [AGENTS.md](../../AGENTS.md)
and the files the section lists.

## Rules for every milestone

- Work on a branch of its own, in focused, signed commits with
  `<crate>: <imperative summary>` subjects (`vendor:` for the vendored crate).
- Record every vendored change in [vendor/README.md](../../vendor/README.md),
  under `alacritty_terminal-0.26.0`, in the same commit.
- Validate the vendored crate with `just vendor-parser-check` and the
  workspace with `cargo fmt --all --check` and `just gauntlet`. Run the
  focused crate tests named in the section first.
- Do not change behaviour outside the milestone's scope. Every visible result
  (rows, row counts, document rows, the view, selections, marks, placements,
  copied text, search results, session sidecars) must stay what today's grid
  gives, unless the section says otherwise.
- Terminal output is untrusted: every new length, count and index has a stated
  bound and every decoder fails closed.

## Overview

| # | Milestone | Effort (days) | Depends on | Runs in parallel with |
|---|---|---|---|---|
| M1 | Read primitives over today's ring; vendored deep readers | 1–2 | — | M2, M3 |
| M2 | Kettle deep readers | 2–3 | M1's signatures (below) | M1, M3, then M5 |
| M3 | `grid/cold/`: codec, shape, rewrap, reference loop | 4–6 | — | M1, M2 |
| M5 | The store in `Storage` | 8–12 | M1, M3 | M2 |
| M6 | Lazy reflow and the in-tree differential test | 5–7 | M5 | — |
| M8a | Scaling tests, fuzzing, documentation, benchmark | 3–4 | M2, M6 | — |

File ownership, so parallel agents do not collide:

| Files | Owner |
|---|---|
| vendored `src/grid/rows.rs` (new), `src/selection.rs`, `src/term/search.rs`, `src/vi_mode.rs`, the copy functions in `src/term/mod.rs` | M1 |
| `crates/kettle-core/src/{search,grid_text,restore,hints}.rs`, `crates/kettle-core/src/term.rs` text helpers, `crates/kettle-core/src/term/command_marks.rs`, `crates/kettle-ui/src/app/ctl.rs` | M2 |
| vendored `src/grid/cold/` (new), `fuzz/` targets `cold_*` | M3 |
| vendored `src/grid/{storage,mod,row}.rs`, `src/grid/cold/store.rs`, the rest of `src/term/mod.rs`, `src/term/horizontal.rs` | M5 |
| vendored `src/grid/resize.rs`, `src/grid/cold_tests.rs` | M6 |

`src/grid/mod.rs`'s module list is the one shared line: M1 added `mod rows;`,
M3 adds `pub mod cold;`. Rebase rather than resolve by hand.

---

## M1: read primitives and the vendored deep readers

**Status.** Landed in #992. The calls live in `src/grid/rows.rs` and take
`impl RangeBounds<Line>` with a separate `visit_rows_rev`, rather than the
`Order` argument sketched below; `with_row`, `row_occupied`,
`row_is_clear`, `Row::occupied` and `visit_cells_after/before` were added
too. Code against `rows.rs`, not the sketch.

**Goal.** Give the grid two read primitives that a cold store can answer
cheaply, implement them over today's ring, and move every vendored reader
that walks rows without bound onto them. No behaviour changes.

**Read first.** Design sections 4.3 and 5.7; vendored `src/grid/mod.rs`,
`src/grid/row.rs`, `src/selection.rs` (`to_range`, `range_semantic`,
`range_lines`), `src/term/search.rs` (`bracket_search`,
`semantic_search_left/right`, `inline_search_left/right`,
`line_search_left/right`), `src/vi_mode.rs` (`ViModeCursor::motion`,
`first_occupied`, `semantic`, `word`), and in `src/term/mod.rs`
`selection_to_string_mode`, `bounds_to_string_mode`, `line_to_string_mode`.

**API** (new `src/grid/read.rs`, re-exported from `grid`):

```rust
/// What a row's end says, without reading its other cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowEnd {
    /// The last column has `WRAPLINE`: the row continues on the next.
    pub wraps: bool,
    /// The last column is a `LEADING_WIDE_CHAR_SPACER`.
    pub leading_spacer: bool,
    /// Every cell is `GridCell::is_empty` (what `Row::is_clear` tests).
    pub clear: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order { OldestFirst, NewestFirst }

impl<T: GridCell> Grid<T> {
    pub fn row_end(&self, line: Line) -> RowEnd;
    /// Row ends from `start` (inclusive) toward older or newer rows, ending
    /// at `topmost_line` or `bottommost_line`.
    pub fn row_ends(&self, start: Line, order: Order) -> RowEnds<'_, T>;
    /// Calls `f` for each row of `lines` in `order` until it breaks.
    pub fn visit_rows<F>(&self, lines: RangeInclusive<Line>, order: Order, f: F) -> ControlFlow<()>
    where
        F: FnMut(Line, &Row<T>) -> ControlFlow<()>;
}
```

`RowEnds` is an `Iterator<Item = (Line, RowEnd)>`. Over today's ring both
primitives index rows directly; the point is that later milestones can
answer them from the cold store.

**Changes.**

1. Add `read.rs` with the API above and unit tests.
2. `line_search_left/right`: walk with `row_ends`.
3. `ViModeCursor::motion` `ParagraphUp/Down`: walk with `row_ends` and
   `clear`; `first_occupied`'s walk over wrapped rows: `row_ends`.
4. `bracket_search`, `semantic_search_*`, `inline_search_*` and the vi word
   and semantic motions: read rows through `visit_rows` one row at a time
   instead of `grid[point]` across rows. Keep each function's cell-level
   logic as it is.
5. `selection_to_string_mode`, `bounds_to_string_mode`,
   `line_to_string_mode`: iterate rows with `visit_rows` (oldest first); the
   wrapped wide character's look-ahead at `grid[line + 1][0]` reads the
   next visited row.

**Invariants.** Results are byte-for-byte what they were. No new allocation
per cell. `to_range` keeps its per-revision cache.

**Tests.**

- `grid::read` unit tests: `row_end` on wrapped, unwrapped, leading-spacer,
  clear and compact rows; `row_ends` both orders stop at the grid's edges;
  `visit_rows` both orders, early break, single-row ranges.
- Every existing test in `selection.rs`, `term/search.rs`, `vi_mode.rs` and
  the copy tests passes unchanged.
- One new test per converted search: a 300-row wrapped line where the
  search's result equals the result computed before the change (record the
  expected values from the unchanged code first).

**Acceptance.** `just vendor-parser-check` and `just gauntlet` pass; no
converted function indexes a row other than through the primitives, except
`grid[point]` on the row in hand.

---

## M2: Kettle deep readers

**Status.** Landed in #993, on M1's `rows.rs` calls.

**Goal.** Move every `kettle-core` and `kettle-ui` reader that can reach
deep history onto `row_end`/`row_ends`/`visit_rows`. No behaviour changes.

**Read first.** Design sections 4.2, 4.3 and 5.7; M1's API above (code against
it; if M1 has not landed, add a private shim with the same signatures over
`grid[line]` and delete it when M1 lands).

**Changes**, by file:

- `kettle-core/src/search.rs`: `row_wraps`, `forward_chunk_end`,
  `reverse_chunk_start`, `bounded_line_search_left/right` use `row_end`;
  `previous_context_char`, `next_context_char` and `materialize_chunk` read
  rows through `visit_rows` (the leading-spacer probe of the previous row
  becomes `row_end(line - 1).leading_spacer`).
- `kettle-core/src/grid_text.rs`: `soft_wraps` uses `row_end`;
  `append_row`, `logical_line_into`, `append_row_text`, `rows_text_bounded`,
  `row_keeps_text` and `new_output` read through `visit_rows`.
- `kettle-core/src/restore.rs`: `snapshot_from` visits rows newest first and
  stops at its budget; `boundary_before_reflow` and `reflowed_boundary` walk
  with `row_ends`.
- `kettle-core/src/hints.rs`: `selection_at` reads its neighbour rows (up to
  16 either side) through `visit_rows`.
- `kettle-core/src/term.rs`: `screen_text_of`, `cells_within`,
  `selected_diagram_sources` through `visit_rows`;
  `commit_local_geometry_inner`'s probe of the row above the cursor through
  `row_end`.
- `kettle-core/src/term/command_marks.rs`: `rest_of_row` (through
  `output_rows_in`) through `visit_rows`.
- `kettle-ui/src/app/ctl.rs`: the selection and screen byte preflights
  through `visit_rows` (or the kettle-core helpers above).

**Invariants.** Search results, haystack limits (64 KiB, 262,144 cells, 256
rows), copied text, session sidecars (version 2), control-API output and
accessibility text are unchanged.

**Tests.** The existing suites of each file pass unchanged. Add a
`kettle-core` test that builds a pane with 2,000 history rows of mixed
wrapped and wide content, then checks `snapshot_from`, `screen_text_of`,
`rows_text_bounded` and a search for a token on the oldest row against
values recorded from the unchanged code.

**Acceptance.** `cargo test -p kettle-core`, `cargo test -p kettle-ui --lib`
and `just gauntlet` pass. `rg 'grid\[Line\(' crates/kettle-core/src
crates/kettle-ui/src` shows no deep reader left (viewport readers may stay).

---

## M3: the cold codec and rewrap module

**Goal.** Implement format 2 and cold-line semantics as a self-contained,
tested module in the vendored crate, not wired into the grid.

**Read first.** Design sections 5.2, 5.3, 5.8 and 5.10; vendored `src/grid/row.rs`,
`src/grid/resize.rs` (`grow_columns`, `shrink_columns`), `src/term/cell.rs`
(`Cell`, `CellExtra`, `Flags`, `Hyperlink`, `HyperlinkBudget`,
`GridCell::is_empty`).

**Files** (all new under `src/grid/cold/`): `mod.rs`, `codec.rs`, `shape.rs`,
`rewrap.rs`, `reference.rs`, `tests.rs`; fuzz targets `fuzz/fuzz_targets/
cold_codec.rs` and `cold_decode.rs`, registered in `fuzz/Cargo.toml` and
wherever `just fuzz-guard` checks the target table; `lz4_flex = { version =
"0.11", default-features = false, features = ["safe-encode", "safe-decode",
"std"] }` in the vendored crate's manifest, with `vendor/Cargo.lock` and
`Cargo.lock` updated (`just deny` must pass; `lz4_flex` is MIT).

**API.**

```rust
// codec.rs
pub struct Caps { pub block_text: usize, pub block_attr: usize, pub block_layout: usize,
                  pub block_records: usize, pub seg_cells: usize, pub seg_text: usize }
impl Caps { pub const PRODUCT: Caps; } // 64 KiB, 256 KiB, 128 KiB, 4096, 65_536, 256 KiB

pub struct BlockBuilder { /* the open block */ }
impl BlockBuilder {
    pub fn new(width: usize) -> Self;
    pub fn begin_line(&mut self);               // resets the regularity flags
    pub fn begin_record(&mut self);
    /// One written row; `wraps`: not the line's last row. `occ` bounds the
    /// cells written since the row was reset (`Row::occ`). `cells` are the
    /// row's stored cells: a compact row that does not wrap may store fewer
    /// than the width, and the missing cells are default.
    pub fn push_cells(&mut self, cells: &[Cell], occ: usize, wraps: bool);
    pub fn end_record(&mut self, cont: bool, extra_rows: u32) -> RecInfo;
    pub fn irregular(&self) -> bool;            // see design 5.3
    pub fn full(&self, caps: &Caps) -> bool;
    pub fn rec_cells(&self) -> usize;
    pub fn rec_text(&self) -> usize;
    pub fn seal(self) -> Block;                 // LZ4 per frame, raw when it does not shrink
}
pub struct Block { /* index fields, three frames, link table */ }
pub fn parse_layout(block: &Block, scratch: &mut Vec<u8>) -> Option<Layout>;   // fails closed
pub fn decode_block(block: &Block) -> Option<Decoded>;                         // fails closed
pub fn text_frame(block: &Block, out: &mut Vec<u8>) -> Option<()>;

// shape.rs: the numbers a resize needs, from layout records alone. Widths
// are u32; every whole-line position, count and sum is u64 (design 5.2).
pub struct Shape { pub w0: u32, pub k0: u64, pub d: u64, pub n: u64,
                   /* wide and lead positions as runs; whether the cold part
                      ends with a leading spacer (an open line's first hot
                      cell is then wide, at d) */ }
pub fn shape_of(records: &[RecMeta], map: &[(u8, u32)], w0: u32) -> Shape;

// rewrap.rs
pub const ALL: u64 = u64::MAX;
pub struct State { pub h: u64, pub k: u64, pub l: u64, pub written: bool, pub alive: SmallSet<u64> }
pub fn next(shape: &Shape, pos: u64, w: u32) -> u64;
pub fn rows_nat(shape: &Shape, h: u64, w: u32) -> u64;
pub fn is_natural(shape: &Shape, st: &State, w: u32) -> bool;
pub fn step(shape: &Shape, st: &State, w: u32, c: u32) -> State;
/// The newest line while it is open (design 5.3, open lines): the state of
/// its cold part and what the grid's loop carries into the first hot row.
pub fn step_open(shape: &Shape, st: &State, w: u32, c: u32) -> (State, Carry);
pub enum Carry { None, Cells(Range<u64>), Spacer }   // Cells: fewer than c
/// The display-offset change from the line's last `below` old rows (those
/// under the view), summed while walking them: no per-row list.
pub fn offset_delta(shape: &Shape, st: &State, w: u32, c: u32, open: bool, below: u64) -> i64;
pub fn trim_front(shape: &Shape, st: &State, w: u32, rows: u64) -> State;
/// Rows `first..first + count` of the line at width `w`, one at a time.
pub fn materialize(shape: &Shape, written: &[Cell], st: &State, w: u32, open: bool,
                   strip: Flags, first: u64, count: u32, out: &mut impl FnMut(Row<Cell>));

// reference.rs: the grid's reflow loop for history rows, verbatim
pub fn reflow_ref(rows: Vec<Row<Cell>>, from: usize, to: usize) -> (Vec<Row<Cell>>, Attribution);
/// The same for a run that reaches the newest line: also returns the loop's
/// state at its end (the cells `buffered` when narrowing; the open row when
/// widening, if it wraps and is short).
pub fn reflow_ref_open(rows: Vec<Row<Cell>>, from: usize, to: usize)
    -> (Vec<Row<Cell>>, Attribution, Vec<Cell>);
```

**Format.** Exactly design section 5.2 (a block also seals when its
layout frame reaches 128 KiB, design 5.8): record header bits (trivial,
one-run, continues, tail), cell-map units (narrow, wide with implied spacer,
wide-alone, leading spacer; at most 31 scalars), tail fields (trailing empty
cells, extra rows), attribute keys (colours, flags incl. an
empty-extra bit, underline colour, link index), text with `\n` after a
line's last record. The implied spacer is the wide cell's colours and flags
without `WIDE_CHAR` and `GRAPHEME`, with `WIDE_CHAR_SPACER`, a space, and the
wide cell's underline colour and link (the same allocation).

**Rewrap rules.** Exactly design section 5.3 (narrowing from the first new
row start past `p - c`; widening from the row containing `p`; surviving
printed spacers; attribution by the pull loop on row lengths; open lines and
their carry, including the spacer-only carry). `rows_nat`
must be computed from runs without per-cell work: a run of narrow units
advances arithmetically, a run of wide units fills `floor(free / 2)` per row.
`Attribution` stays a per-row list only in `reference.rs`, whose rows are
materialized anyway.

**Numbers.** Positions and counts within a line are `u64`, because the line
cap is in rows: at `scrollback = infinite` (10,000,000 rows) and 500
columns, one line holds 5 × 10⁹ cells. Record fields stay `u32` varints (a
segment is at most 65,536 cells). Sums that an input could push past `u64`
use checked arithmetic, and the decoder fails closed on records whose
counts do not add up.

**Invariants.**

- `decode(encode(rows))` equals `rows` cell for cell at the written width,
  for any rows, including irregular ones (the codec is total).
- `materialize(st).len() == st.k` for every reachable state.
- For regular lines, `step` and `materialize` agree with `reflow_ref` on the
  same rows, and `reflow_ref` agrees with `Grid::resize` on a grid holding
  only that line (checked in tests).
- The decoder never panics and bounds every allocation before reserving:
  each decompressed frame by `MAX_FRAME_BYTES` (16 MiB), records by
  `MAX_BLOCK_RECORDS` (`2^17`), and both the attribute prototype table and
  rebuilt `Cell` vector by `MAX_BLOCK_CELLS` (`2^19` cells, 24 B per cell
  inline plus combining-mark storage bounded by the raw text frame, with
  links cloned by `Arc`).

**Tests** (`tests.rs`, property tests with a seeded generator; no new
dependency):

- round trip of random row sequences (every flag, all colour kinds,
  underline colours, links, 0–30 marks, wide, wide-alone, leading spacers,
  empty extra storage, trailing typed spaces, erased continuation rows);
- for random regular lines and width sequences (2–200 columns, both
  directions): `step`/`materialize` against `reflow_ref`, and `reflow_ref`
  against `Grid::resize` of a grid holding the line;
- layout-only fields (`n`, `d`, `k0`, wide and lead positions) against a
  scan of the cells;
- regularity flags against a full scan;
- the review's shapes: padded 150-cell lines 200→100, 130-cell lines
  100→120, an erased continuation row at 200 (no resize, 200→100, and
  200→250→100), DECCARA on a wide cell alone 200→50; each against the grid;
- `step_open` and its carry against `reflow_ref_open` on random open lines,
  both directions, including a cold part that ends with a leading spacer
  and the spacer-only carry;
- past `u32::MAX`: a shape built from runs, without cells, for one line of
  5 × 10⁹ narrow cells at 500 columns with wide units placed past position
  `u32::MAX`. Check `next`, `rows_nat`, `step` 500 → 2 → 7, `trim_front`
  to 10,000,000 rows and `offset_delta` against closed-form counts, and
  check that nothing allocates per row;
- `rows_nat` from runs against `rows_nat` from position lists, on lines of
  each of design section 7.2's corpus kinds, at widths 2, 3, 7, 77, 119, 121
  and 200;
- fuzz: `cold_codec` (arbitrary rows round-trip), `cold_decode` (arbitrary
  bytes never panic).

**Acceptance.** `just vendor-parser-check`, `just fuzz-check`,
`just fuzz-guard`, `just deny` and `just gauntlet` pass; a 10-minute run of each fuzz target finds nothing; the
encoder takes at most 300 ns per 100-character ASCII line in a release
benchmark (`cargo test --release -- --ignored cold_encode_speed`) on the
reference Linux host.

---

## M5: the store in `Storage`

**Goal.** Store history older than the hot ring in the cold store, behind
`Storage`, with every count, row and document row unchanged. Column reflow of
cold lines stays eager in this milestone (decode, `reflow_ref`, re-encode) so
that M5 lands alone; M6 makes it lazy.

**Read first.** Design sections 5.1, 5.4–5.8 and 5.13; vendored
`src/grid/{storage,mod,row,resize}.rs`, `src/term/mod.rs` (`Term::new`,
`swap_alt`, `clear_screen`, `reset_state`, `scroll_up_relative`,
`clear_leading_wide_spacer`, `write_at_cursor`, `resize_pulling_history`),
`src/term/horizontal.rs`, and M3's module.

**Changes.**

1. **History store.** `Storage<T>` gets `history: H` where `H:
   HistoryStore<T>`; `Grid<Cell>` uses `ColdStore`, the test grids a no-op
   store whose behaviour is today's. `HistoryStore` covers: rows count,
   `Index<Line>` for cold rows (view window or arena), migration, eviction,
   promotion, column change, clear, partial-wrap clear.
2. **Hot ring.** For `Grid<Cell>` with a cold store: today's ring, with its
   history capped at `H = max(4 × lines, 256)` rows. Keep compaction as it
   is (`compact_new_history`, `Row::recycle`, spare rows, `settle_rows`'
   compaction of history rows), so that up to `H` rows of history cost
   exactly what they cost today.
3. **Migration.** In `Grid::scroll_up` (region starting at line 0), before
   the rotation reuses them, hand each row leaving the ring to the encoder
   in its compact form: `begin_line` at a line's first row, `push_cells`
   with the row's stored cells (a compact row that does not wrap may store
   fewer than the width, and the missing cells are default; a wrapping row
   is never shortened), `end_record` at a row without `WRAPLINE` or at a
   segment cap, `seal` when the block is full.
   A line whose encoder flags say irregular at its end keeps its records
   (the codec is total) and is marked irregular in the block's side table;
   a column change decodes it and handles it as design section 5.3 says,
   keeping the result as rows. The encoder runs on the parser thread (the
   print gate passed); the worker of design section 5.6 is not built.
4. **Index.** Blocks in a `VecDeque` with live record ranges and row counts;
   prefix sums with an offset; per-block side table of line states
   (design 5.3) and irregular lines.
5. **Eviction.** `update_history`, the line cap in `scroll_up`, and
   truncation after reflow evict rows from the oldest end exactly as today
   (head trim of the oldest line; `history_origin` by rows). `clear_history`
   and `reset` drop the store.
6. **Promotion.** Rows, not lines (design 5.5, steps 1 and 4.5): whole
   lines from the newest end while they fit, then the last rows of the next
   line. A cut line becomes open: its state keeps the rows that stay cold,
   `l` moves to the end of its last cold row, and its link counts drop for
   links that only the moved rows used. Promotion moves at most `pull + H`
   rows before a pull and `lines + H` after a widening, whatever the line
   lengths. When an open line grows again, re-encode its last live record
   up to the end of its cold rows (at most one segment) into the open block,
   then append the new rows.
7. **Reads.** The view window (viewport ± 16 rows) is filled in every `&mut`
   path that moves the view or the content under it. It holds its own
   decoded rows and pins no block. `row_end`, `row_ends` and `visit_rows`
   are answered from the index and layout records, and `visit_rows` builds
   one row at a time. The arena fallback has a debug counter and holds at
   most `lines + 32` rows. The decoded-block cache is a hard 2 MiB, LRU,
   with nothing pinned: a block that would not fit is used from scratch and
   not cached. Read memory per pane stays within design 5.8's bound.
8. **Links.** The block link table holds the cells' `Hyperlink`s with live
   line counts (design 5.8); decoding clones them.
9. **Partial wraps.** Epoch for sealed blocks, in-place clear for the open
   block; `clear_partial_wraps` stops scanning history.
10. **Alternate screen.** The store belongs to the primary grid and moves
    with it on `swap_alt`.
11. **Column change** (this milestone only): decode every cold row back into
    the ring, run today's reflow over the whole history, and hand the rows
    past `H` to the encoder again. This is correct, and as slow and as
    memory-hungry as today. It needs no carry. M6 replaces it.
12. **Grid plumbing.** Every store change bumps `Grid::revision`. `Clone`
    shares sealed blocks (`Arc`) and copies the side tables and the open
    block. With the `serde` feature (on by default), `Storage` serializes
    cold rows materialized at the current width, so the serialized form is
    today's; deserializing builds a grid whose history is all hot.
    `update_history_on_growth` keeps deferring the cap to the next scroll,
    which then evicts rows as above.

**Invariants.**

- Every row a reader sees, `history_size`, `history_origin`,
  `display_offset`, the cursor, selections and the OSC 8 budget's charge are
  what the grid without the cold store gives, after every operation.
- `Line(-1)` is never cold while the cold store is non-empty.
- History memory never exceeds today's, at any history size. Up to `H`
  rows it is today's compact rows. Past `H`, cold lines cost less than the
  compact rows they replace. The store's fixed overhead (an empty index and
  an open block whose buffers grow with content, nothing preallocated) is at
  most 1 KiB per pane. Read memory is design 5.8's fixed amount per pane.

**Tests.** `src/grid/cold_store_tests.rs`:

- migration of plain, wrapped, wide, padded, linked and irregular lines;
- eviction cutting into the oldest line;
- promotion on a pull and on widening;
- a completed line of at least `20 × H` rows, then a pull of one row:
  promotion moves at most `1 + H` rows, the line stays partly cold and reads
  back unchanged;
- an open line of at least `20 × H` rows (cursor still on it) cut by a
  pull, then more output on it, with rows, links and `history_size` against
  the grid without the store;
- clear and reset; the alternate screen;
- `visit_rows`/`row_ends` against the rows;
- link budget charges after eviction and promotion;
- read memory: a 300 × 100 view scrolled into cold rows whose every cell
  has 30 combining marks. The cache stays at or under 2 MiB, no block is
  pinned, and the view window holds `lines + 32` rows;
- history memory at every size: panes of 1 to `H + 200` lines of `seq`
  output at 190 columns, and of 100-character lines, each measured with and
  without the store, line by line. The store's side may exceed the other
  only by the fixed overhead (at most 1 KiB);
- encoding from compact rows: rows compacted to a few cells, rows of only
  default cells, and wrapping rows, each round-tripped against the grid.

All existing vendored tests pass, including the representation tests that pin
compaction: hot rows keep it. The differential test of M6 can start here with
column changes handled eagerly.

**Acceptance.** `just vendor-parser-check` and `just gauntlet` pass. A
1,000,000-line C31 W1 print on the reference host, with compaction kept on
the hot ring, is within 5% of the candidate's median. The print-path
prototype, whose ring did not compact, measured 0.70 s against 1.42 s.
Resident memory at 1M filler lines is under 60 MiB.

---

## M6: lazy reflow

**Goal.** Replace M5's eager column change for cold lines with the
metadata recount of design 5.3 and 5.5, and land the differential test.

**Read first.** Design sections 5.3 and 5.5; M3's `rewrap.rs`; M5's store.

**Changes.** On a column change (design 5.5, step 4):

1. Seal the open block.
2. **Cold pass**, oldest first:
   - regular lines: `step` (stored state or natural). Lines wholly below the
     view add `k' - k` to the offset; the line under the view's bottom edge
     adds `offset_delta`;
   - the newest line, if open: `step_open`. Its carry starts the hot pass;
   - runs of irregular lines plus the line after them: `reflow_ref`, or
     `reflow_ref_open` when the run reaches the newest line, then split the
     result into lines;
   - drop side-table entries that became natural, and rebuild the `u64`
     prefix sums.
3. **Hot pass**: `grow_columns`/`shrink_columns` over the hot ring and
   screen only, started from the carry. When widening, the carry is the last
   row pushed, so the first hot row is pulled into it; when narrowing, it is
   `buffered`. The loop gets `rows_above`, the cold rows at the new width, so
   that its screen-fill padding and the cursor's available rows count the
   whole history.
4. Truncate to the cap, cold rows first. Clamp the view.
5. Promote for the screen (design 5.5, step 4.5).

**Invariants.** As M5, plus:

- A resize decodes no cells and builds no rows for ordinary cold lines.
  Decoding is limited to the newest open line's carry cells, fewer than one
  row at the new width, from each block they overlap; the irregular runs;
  and the promoted rows.
- No resize promotes more than `pull + H` or `lines + H` rows.
- A resize allocates nothing proportional to history.

**Tests.** `src/grid/cold_tests.rs`: the differential test. Two grids on the
same random operations, one with the cold store (hot ring of 1–8 rows,
caps from one cell up) and one without; after every operation compare every
row (cell for cell), `history_size`, `history_origin`, `display_offset`, the
cursor and the link budget. The operation mix is design section 7.1's,
including scripted padded lines, erased continuation rows, DECCARA on a wide
cell alone, DCH on wrapped rows, wide characters into the last column, a
wide paragraph followed by scrolling into history and a resize, a completed
line many times longer than the hot ring followed by a small pull, and an
open line as long (sometimes made irregular by DCH on a wrapped row)
followed by a column change and more output on it, including a carry that
crosses a block boundary (an open ASCII line written at 100 columns past
the 64 KiB text cap, then widened to 500) and one that spans several blocks
the attribute cap sealed early, and a widening whose new row of `c - 1`
cells ends at the cold end before a wide cell the line stores past it. A
fixed seed budget runs
in CI (about 30 s); `COLD_MODEL_SEEDS` raises it. Reintroduce each defect
listed in design section 7.1 once, by hand, and record that the test
catches it. Counters on the store prove the first invariant: blocks decoded
and rows built per resize, by cause (carry, irregular run, promotion), and
none for ordinary lines. Carry decodes are checked against the blocks the
carry overlaps, not against one block.

**Acceptance.** The differential test passes 1,000,000 operations;
`just vendor-parser-check` and `just gauntlet` pass; at 1M filler lines a
width change takes under 50 ms of grid time on the reference host. The cold
pass alone stays under design section 7.3's ceilings: for text, 50 ms at 1M
lines and 500 ms at 10M; for emoji sequences, 300 ms and 3 s. M0's
run-streamed recount measured 15–44 ms and 0.14–0.41 s for text, and
242 ms and 2.4 s for emoji sequences.

---

## M8a: scaling tests, fuzzing, documentation, benchmark

**Goal.** Close 6.0's part of the work.

**Changes.**

- Performance-lane tests (ignored by default): 10k, 100k and 1M lines;
  growth exponent under 1.1 for print, memory and search; bytes-per-line
  ceilings per corpus (the design's section 7.2 figures plus 20%).
- Resize tests (performance lane). The cold pass of a column change stays
  under the design's section 7.3 ceilings at 1M and 10M lines. The 10M
  case uses ten distinct copies of 1M lines' blocks, because a 10M-line
  legacy grid does not fit. The resize itself is not expected to be
  independent of history size: the pass is linear. A counter check runs at
  1M lines: a width change decodes no cells and builds no rows for ordinary
  cold lines. Decoding is limited to the open line's carry (the blocks it
  overlaps), the irregular runs and the promoted rows.
- History memory at small sizes, as in M5's test, on the finished store.
- Fuzzing: `cold_codec`, `cold_decode`, and the existing `term` target with
  the cold store and tiny caps, one hour each.
- Documentation: `docs/ARCHITECTURE.md` (scrollback row storage),
  `docs/PERFORMANCE.md`, `docs/TESTING.md` (the differential test),
  `vendor/README.md`; the design document's status.
- A full C31 run on the reference host.

**Acceptance.** All of the above recorded in the pull request, with the C31
pack.

---

## Later

- **M4**: count resident bytes against `scrollback-bytes`, with Settings and
  `docs/CONFIG.md` describing counted bytes.
- **M7**: off-lock search over cold text frames (blocks are immutable;
  clone the `Arc`s under the lock), a copy fast path for whole cold lines.
- Compressed link strings with a shared charge token.
- Re-encoding irregular lines after their rewrap instead of keeping them as rows.
