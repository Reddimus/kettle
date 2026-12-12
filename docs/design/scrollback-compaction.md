# Compact scrollback storage

Kettle keeps scrollback history older than a small ring of recent rows as
compressed logical lines, inside the vendored `alacritty_terminal` grid. This
page says what that store is and why it is built that way. The code lives in
`vendor/alacritty_terminal-0.26.0/src/grid/cold/`;
[Scrollback row storage](../architecture/terminal-core.md#scrollback-row-storage)
gives the short overview, and [Performance](../PERFORMANCE.md) the
measured results.

## 1. Summary

- **Three tiers.** The screen and a hot ring of the newest
  `H = max(4 * lines, 256)` history rows stay ordinary `Row<Cell>`s, compacted
  as history rows always were, so history never costs more than plain compact
  rows at any size. Older history is *cold*: logical lines encoded as UTF-8
  text, a cell map and interned attribute runs, in immutable blocks of three
  LZ4 frames with hard size caps.
- **Exact lazy reflow.** A cold line keeps the form it was written in and, only
  when it needs one, a few integers of state. A column change recounts every
  cold line's rows from its layout record by the grid's own wrap rule; rows are
  rebuilt only when something reads them. Every row, row count, document row,
  display offset and link charge equals what the grid without the store holds.
- **Bounded promotion.** A resize moves at most a suffix of rows back into the
  hot ring, never a whole long or open line.
- **Print path.** Rows leaving the hot ring are encoded on the parser thread
  from their compact form. No worker thread is needed.
- **Reads.** The rows near the viewport are decoded into a view window before
  the frame, so per-frame readers stay unchanged. Deep readers use row calls
  that answer from layout records or decode one block at a time.
- **No disk spill**, and the `scrollback` line cap keeps its meaning.
- **64-bit lines.** One line can pass `u32::MAX` cells, so every whole-line
  position and count is 64-bit.

## 2. The problem

Before this store, every history row was a `Row<Cell>` of 24-byte cells. A plain
100-character line cost about 2,480 bytes, a 1,000,000-line history about
2.4 GB, and a column change rewrapped every row: over a second at 1M lines,
leaving about 4 GB resident because reflow rebuilt each row at full width
before compacting it again. Terminals built on VTE keep the same history in
about 20 bytes per line, Ghostty in about 48.

The benchmark's 100-character line (a 9-digit counter, a space and 90
characters from a repeated 37-character alphabet) compresses unusually well,
so those small figures are best cases. Section 7.2 measures the store against
twenty kinds of output for that reason.

## 3. What other terminals do

Read from source: VTE 0.84.0, Ghostty 1.4.0, kitty, WezTerm, Konsole 25.12.3
and Windows Terminal, as of late 2026.

| | History storage | Reflow | Search over old history |
|---|---|---|---|
| VTE | Hot ring of cells; older rows frozen into three unnamed temp files (UTF-8 text, row records, attribute changes), LZ4 per 64 KiB block, AES-256-GCM | Eager, but rewrites only the row index | Per paragraph, rebuilds cells for each row, on the main thread |
| Ghostty | Fixed-size pages of 8-byte cells, full-width rows; idle history pages LZ4-compressed in RAM | Eager, decompresses everything | Dedicated thread, one page per lock, decodes compressed pages |
| kitty | Ring of 12-byte cells; optional text-only pager ring | Eager, about 2x peak memory | None built in; history is piped to a pager |
| WezTerm | Most rows as text plus attribute runs (not interned) | Eager over all rows | 1,000-row chunks of stored text, under the terminal lock |
| Konsole | 16-byte cells plus a line index; plaintext temp files in unlimited mode | Eager, rebuilds only the line index | Decodes all history into one string |
| Windows Terminal | Rows sized to the window (UTF-16 text, column offsets, attribute runs) | Eager copy into a new buffer | Regex over every row, under the write lock |

What this settles:

1. Splitting text from attributes is what makes history small. The
   cell-per-column designs cost 576 to 1,700 bytes per 100-character line.
2. Compressing large blocks takes it from about 100 bytes to tens of bytes.
   Compress at write time, not on idle (as Ghostty does), or memory peaks
   during exactly the floods that need it least.
3. Every surveyed terminal reflows eagerly; the fast ones rewrite only an
   index. A store of logical lines whose row counts come from metadata can
   skip even that.
4. Searching rebuilt cells is slow; search should read stored text.

## 4. Constraints

Everything else in Kettle sees history through the grid, and none of it may
change:

1. **Counts and identity.** `history_size`, `topmost_line`, `display_offset`,
   `history_origin` and document rows (`history_origin + history_size + line`)
   anchor prompt and command marks, image placements, search tokens, the
   graphics and row journals, session-restore boundaries and the control API.
   They need exact row counts at the current width and an origin that only
   grows.
2. **Per-frame viewport readers** (rendering, `PaneSnapshot` with its 13-row
   media-card band, link and placeholder scanning, hints, accessibility text)
   read rows near the viewport through `&Grid`, by `grid[point]` and `&Row`.
3. **Deep readers** walk history without a bound: copy, search, selection
   expansion, vi motions, session snapshots, control-API scrapes and command
   output.
4. **Writers** reach history only by scrolling, eviction, clears, reflow and
   two writes to the newest history row, `Line(-1)`, when a wide character is
   overwritten or a rectangle operation clears a leading spacer.

The `scrollback-bytes` setting turns into a line cap from a full-width
estimate per line, and OSC 8 links are charged to a per-pane budget limited by
the same setting (see [CONFIG.md](../CONFIG.md)). Session restore saves rows as
text with SGR, independent of the in-memory layout
([SESSION-RESTORE.md](../SESSION-RESTORE.md)).

## 5. Design

```mermaid
flowchart TB
    accTitle: Compact scrollback tiers and data flow
    accDescr: The parser prints into the screen. Rows scrolling off the screen enter the compact hot ring. A row leaving the full ring is encoded into the open block, which seals into an immutable compressed block. The view window copies decoded rows near the viewport for per-frame readers, deep readers read layout records or decode one block at a time, and a column change recounts cold lines from layout frames and hands a short carry to the hot pass. Resizes move a bounded suffix of cold rows back into the hot ring.
    parser[Parser thread] -->|prints| screen
    subgraph grid["Storage in the vendored grid"]
        screen["Screen<br/>full-width rows"]
        hot["Hot ring<br/>newest H compact rows"]
        open["Open block<br/>records being added"]
        sealed["Sealed blocks<br/>text, layout and attribute frames<br/>plus a link table"]
        screen -->|scroll_up| hot
        hot -->|"row leaves the ring:<br/>encode"| open
        open -->|"a cap is reached:<br/>seal with LZ4"| sealed
        sealed -.->|"promotion:<br/>a bounded suffix of rows"| hot
    end
    sealed -->|decode| cache["Decoded-block cache<br/>2 MiB, LRU"]
    cache --> window["View window<br/>viewport and 16 rows each side"]
    window --> frame["Per-frame readers"]
    sealed -->|"layout records,<br/>or one block at a time"| deep["Deep readers<br/>row calls in grid/rows.rs"]
    sealed -->|"layout frames only"| pass["Column change:<br/>cold pass"]
    pass -->|"carry, under one row"| hot
```

### 5.1 Tiers

| Tier | Holds | Form | Size |
|---|---|---|---|
| Screen | the visible lines | full-width `Row<Cell>` | the screen |
| Hot ring | the newest history rows | compact `Row<Cell>`, with `Row::recycle` and spare rows | at most `H` rows |
| Cold blocks | everything older | records in sealed, LZ4-compressed blocks | the line cap |
| Open block | the records being added | the same encoding, uncompressed | one block |
| View window | cold rows near the viewport while scrolled back | its own decoded `Row<Cell>` copies at the current width; pins no block | the viewport and 16 rows each side |
| Decoded-block cache | recently decoded blocks | decompressed frames | 2 MiB per pane, LRU |

Rows leave the full hot ring one at a time, oldest first. The encoder appends
each to the open record of its logical line; a row without `WRAPLINE` closes
the line. A line still being written can therefore have older rows cold and
newer rows hot; the store calls it *open*. The hot ring absorbs everything
that writes to history: the engine's writes to `Line(-1)` and the reflow of
recent rows.

### 5.2 Encoding (format 2)

A **block** is immutable once sealed and holds *records*. A record is one
segment of a logical line: whole rows, at the width the block was written at.
Each block has:

- an uncompressed index entry: first line, record count, live record range,
  width, rows at the current width, frame sizes and the partial-wrap epoch;
- a **text frame**: each unit's scalars as UTF-8 (a cell's character, then
  its combining marks; a spacer holding a space adds nothing), and `\n` after
  a record that ends its line. A line's text is one run, so the frame can be
  searched directly;
- a **layout frame**: per record a header byte, the cell count or the cell
  map, and two optional tail fields. This is all a resize reads;
- an **attribute frame**: the block's interned attributes (colours, flags,
  underline colour, link index, and whether the cell has empty extra
  storage), then per record its attribute runs;
- a **link table**: the cells' own `Hyperlink` allocations, deduplicated by
  pointer, each with a count of the live lines that use it.

The cell map is a run-length list of *units*:

| Kind | Cells | Meaning |
|---|---|---|
| narrow | 1 | any cell that is not one of the kinds below |
| wide | 2 | a `WIDE_CHAR` cell and the spacer printing leaves after it (implied) |
| wide-alone | 1 | a `WIDE_CHAR` cell whose spacer differs from the implied one (after DECCARA on the wide cell only, say); the spacer is the next unit |
| leading spacer | 1 | a `LEADING_WIDE_CHAR_SPACER` at the end of a written row, kept with its attributes |

The two tail fields cover what the grid's reflow treats specially:

- **trailing empty cells**: stored cells after the last non-empty one (typed
  spaces carry `DRAWN` and are stored, but reflow drops them);
- **extra rows**: rows beyond `max(1, ceil(cells / width))`, so a line whose
  continuation row was erased keeps that row.

Interior rows are stored in full; the last row drops its trailing default
cells, and `WRAPLINE` on every row but the last is implied. Every other flag,
SGR bit, combining mark, underline colour and kitty placeholder cell
round-trips exactly.

A segment is cut at a row boundary once it reaches 65,536 cells or 256 KiB of
text, and when its block seals. Segments of one line rewrap as one line.

**Number widths.** Fields inside a record fit 32 bits and are stored as
varints. A whole line's numbers do not: the line cap counts rows, and
`scrollback = infinite` allows 10,000,000 of them, so one line at 500 columns
can hold 5 billion cells. Every whole-line position, count and running sum is
therefore a `u64`, with checked arithmetic where input could overflow it.

### 5.3 Cold-line semantics

Cold lines rewrap exactly as the grid's eager reflow would have, over any
sequence of resizes, trailing blanks included. `grid/cold/rewrap.rs` holds the
rules; this section says what they rest on.

**One function.** `next(pos, w)` is where the row that starts at `pos` ends at
width `w`: `pos + w`, or one less when the cell at `pos + w - 1` is wide (that
row then ends with a leading spacer). That is the grid's wrap rule. The
recount, the state step, the decoder and the display-offset change all derive
from it, and the decoder checks that it builds exactly the rows the recount
counted.

**State.** Each line has a state `(h, k, l, alive)`: where it starts (rows
evicted from the front of the oldest line), its rows at the current width,
where trailing blanks were cut, and which printed leading spacers survive.
Most lines are *natural*: their state follows from the layout record alone,
and they store nothing. Only these lines store a state, in a per-block side
table outside the immutable frames:

| Line | Why it differs from the natural state |
|---|---|
| Its last written row is blank (an erased continuation row) | it has more rows than its content, until a resize merges the blank row away |
| It has typed trailing spaces that a narrowing cut | the cut is permanent, as in the grid |
| A widening kept one of its printed leading spacers | the grid keeps the original cell when a pulled row ends exactly on it |
| It is the oldest line and the line cap evicted some of its rows | its start moved |

A later resize that makes a line natural again drops its entry.

**Narrowing and widening** follow the grid's `shrink_columns` and
`grow_columns` row by row, computed from runs of the cell map rather than
cells. Two details are easy to get wrong. A narrowing rebuilds the last old
row from the first new row start past `p - c` (old last-row start minus new
width), which differs from the row containing `p` when wide characters sit
nearby. A widening keeps the old last row's remainder only if it holds a
non-empty cell.

**Irregular lines.** A line is irregular when a layout flag sits where
printing and reflow never put one: `WRAPLINE` before a row's end (DCH and ICH
move it, and readline uses DCH on wrapped command lines), a leading spacer not
followed by a wide character, or a wide character without its spacer. The
grid's reflow can merge such a line with the next. The encoder flags it while
encoding; a column change decodes it and runs `reference.rs`, a port of the
grid's own reflow loop, over it and the line after it, and keeps the result
as rows. Irregular lines are rare outside DCH-edited command lines.

**Open lines.** The newest cold line can be open: its last cold row wraps
into the first hot row. A column change steps its cold part up to the end of
its last cold row and stops. What the grid's loop would be holding at that
point, fewer cells than one new row, is the *carry*: the hot pass starts from
it. A narrowing carries the cells it would hold in `buffered`; a widening
carries the row still being filled. One case carries a lone leading spacer:
when a pull takes all of the last cold row except its spacer, the spacer stays
as a one-cell row and the first hot row is pulled into it. A cold part that
ends with a leading spacer records it, so the shape knows the first hot cell
is wide without reading the hot row.

**Display offset.** A scrolled view follows its top row, not its bottom edge.
Narrowing counts new rows starting with that row, so its first fragment stays
in view. Widening counts merges strictly below it, so a continuation pulled
into the preceding row follows that row instead of skipping to the next line.
Only the line crossing this boundary needs per-row attribution. The store
sums it over runs, since one line can hold millions of rows. A taller screen
can pull the anchor into the screen before reflow, so the grid clamps the
result only after both dimensions change. A live view stays at the bottom.

### 5.4 Coordinates and eviction

The grid keeps its signed `Line` space. History rows are the cold rows (every
cold line's `k`) followed by the hot rows. A deque of per-block row counts,
with an offset so dropping the oldest block is O(1), gives `u64` prefix sums;
finding a `Line` is a binary search over blocks and a walk over one block's
records.

- `history_size` is the exact number of rows at the current width.
- The line cap evicts rows, not lines. When it cuts into the oldest line, that
  line's `h` moves past the evicted rows, and `history_origin` advances by
  exactly the rows removed.
- `display_offset` and selections are counted in rows and keep their meaning.
- Evicting a whole block frees it. A block keeps a live record range, so
  eviction at its front and promotion at its back are O(1).

### 5.5 Resize

A resize (`Grid::resize_pulling_history`) runs these steps:

1. **Promote for the pull.** When the pane grows taller, it takes
   `pull = min(added lines, history_pull)` rows from the newest end of
   history. If the hot rows number fewer than `pull + H`, the newest
   `pull + H - hot` cold rows move into the hot ring first.
2. **Clear partial wraps.** Seal the open block and bump the store's
   partial-wrap epoch, so blocks written before it drop `PARTIAL_WRAPLINE`
   when decoded. Only rows the store keeps decoded (irregular lines and the
   view window) are cleared in place.
3. **Lines.** `grow_lines` or `shrink_lines` on the screen and hot ring.
4. **Columns**, when the width changes from `w` to `c`:
   1. Seal the open block.
   2. **Cold pass**, oldest line first: step every cold line (section 5.3) and
      add its display-offset change. Runs of irregular lines go through the
      reference loop. If the newest cold line is open, the pass stops there
      and returns its carry.
   3. **Hot pass**: the grid's loop over the hot ring and screen, started
      from the carry. Its screen-fill padding and the rows available above the
      cursor count the cold rows at the new width (`rows_above`), which the
      cold pass just computed.
   4. Truncate to the line cap from the oldest end, and clamp
      `display_offset`.
   5. **Promote for the screen.** A widening can merge hot rows until fewer
      than `lines + H` remain, leaving cold rows under the screen. Move the
      newest `lines + H - hot` cold rows into the hot ring.

**Promotion moves rows, not lines**: whole lines from the newest end while
they fit, then the last rows of the next line. The cut line becomes open, and
its link counts drop for links only the moved rows used. Promotion moves at
most `pull + H` rows in step 1 and `lines + H` in step 4.5, however long the
lines are. The `H` margin keeps `Line(-1)`, where the print path writes, out
of the cold store.

A write through `IndexMut` to a cold row promotes rows down to it first. Kettle
never resizes a grid to one column, but if the engine is asked to, or to change
columns without reflow, it promotes all cold history and lets the grid's own
rules apply. A grid wider than 65,535 columns keeps no cold store.

The cold pass is linear in history: `history_size` must be exact after a
column change, and it is a sum over every cold line. For ordinary lines the
pass reads layout frames only, decodes no cells, builds no rows and allocates
nothing per line. The only cells it decodes are the carry's, from each block
the carry overlaps, and those of irregular runs. Making the pass lazy per
block would need row counts that are not yet known, both for the line cap's
truncation and for the view, so it stays eager. Section 7.3 gives its
ceilings.

### 5.6 Print path

The hot ring is the grid's ring with its history capped at `H` rows. Rows
entering history are compacted as before (`compact_new_history`,
`Row::recycle`, spare rows), so up to `H` rows of history cost exactly what
compact rows cost. When the ring is full, `scroll_up` hands each row that
leaves it to the encoder before the rotation reuses it. The encoder reads the
row's stored cells in compact form: a row that does not wrap may store fewer
cells than the width, and its missing cells are default. Encoding is one pass
with an ASCII fast path, then a cheap seal (LZ4 of at most 64 KiB of text)
every few hundred lines.

The encoder runs on the parser thread. A prototype of this path printed 1M
lines in about half the old grid's time, because history no longer grows to
gigabytes of rows, so a worker thread would add complexity without a gain.

### 5.7 Access paths

- **Rendering.** Every `&mut` path that moves the view or the content under
  it (`scroll_display`, `scroll_to_point`, `vi_goto_point`, resize, output
  while scrolled back) decodes the rows the viewport needs, plus 16 rows each
  side, into the view window before returning. The margin covers the 13-row
  media-card band and the 16-row reach of hint selection. `Index<Line>` then
  serves those rows like hot ones, so per-frame readers, which only hold
  `&Grid`, need no change. The window owns its row copies and pins nothing, so
  the cache bound in section 5.8 holds. Rows already in the window stay as the
  view moves.
- **Fallback.** `Index<Line>` on any other cold row decodes into an
  append-only arena owned by the grid, cleared on the next `&mut` access. It
  holds at most `lines + 32` rows; a further read gets a blank row. Every
  fallback read is counted (`Grid::cold_fallback_reads`), and tests fail if a
  deep reader uses it.
- **Deep readers** use the row calls in `grid/rows.rs` (`row_end`,
  `row_ends`, `row_occupied`, `row_is_clear`, `with_row`, `visit_rows`,
  `visit_rows_rev`, `visit_cells_after`, `visit_cells_before`). Over cold rows
  the metadata calls answer from layout records without decoding text, and the
  visitors build one row at a time into a scratch row, decoding one block at a
  time. Bulk readers do not fill the shared cache.
- **Search** runs the find bar's time-budgeted scheduler over the visitors, so
  it decodes cold rows as it goes (section 8).
- **Session snapshots** read the newest rows through the visitors and write
  the same format as before.

### 5.8 Memory, caps and links

- **Block caps.** A block seals as soon as its text reaches 64 KiB, its
  attribute frame plus link table reaches 256 KiB (each link counted as id +
  URI + 128 bytes, the OSC 8 budget's charge), its layout frame reaches
  128 KiB, or it holds 4,096 records. It can pass a cap only by the row that
  reached it, and one row is bounded by the width. The layout cap is for
  hostile rows: DCH and ICH can leave spacer cells that store no text, so a
  row of them grows the cell map alone. Fixed ceilings above the caps
  (`BlockBuilder::full`) make every sealed block decodable.
- **Links.** The link table holds the cells' own `Hyperlink` allocations, each
  with a count of live lines using it. Evicting or promoting a line, or
  removing the last cell of a line that uses a link (a narrowing cut, a head
  trim, a promotion cut or a carry), decrements the count, and at zero the
  entry and its charge go. The per-pane OSC 8 budget therefore charges exactly
  the links the grid would keep. Decoding clones the `Arc`s, so the pointer
  fast path in link scanning keeps working.
- **Read memory** per pane, none of it growing with history:
  - the view window: at most `lines + 32` rows, each costing what a screen row
    with the same content costs;
  - the decoded-block cache: at most 2 MiB, LRU, nothing pinned; a block that
    would not fit is used from scratch and not cached;
  - a parsed-layout cache of about 1 MiB;
  - decode scratch for one block: about 2.2 MiB at peak for a full ASCII
    block, and at most about 6.3 MiB plus one row for a hostile block of
    stray spacers (the builder's ceiling of 2^18 cells);
  - the fallback arena: at most `lines + 32` rows, empty in tests.

  The read caches are allocated on the first cold read, so the store's fixed
  footprint stays at or under 1 KiB per pane.
- **History never costs more than compact rows, at any size.** Up to `H` rows
  it is compact rows, byte for byte. Past `H`, each row that leaves the ring
  is replaced by its share of a cold line, which costs less (section 7.2).
- **Against `scrollback-bytes`.** The estimate charges a full-width row per
  history line. Compact hot rows cost at most that and cold lines far less, so
  history stays inside the estimate. The line cap, and so the number of lines
  kept, is unchanged.

### 5.9 No disk spill

Kettle keeps history in memory only:

- **Privacy.** Terminal output carries secrets. Anything on disk can outlive
  the process in backups, snapshots, crash reports or worn flash blocks. Even
  VTE's careful spill (unnamed files, owner-only, AES-256-GCM with a key held
  only in memory) leaves plaintext in heap buffers and swap.
- **No need.** At a few to tens of bytes per typical line, 1M lines fit in the
  default 64 MB budget. Spill matters only for tens of millions of lines of
  high-entropy output.
- **Cost.** Cross-platform temp files, disk-full handling and key management
  are real work with real failure modes.

An opt-in spill, if ever wanted, should follow VTE's hygiene: unnamed or
immediately unlinked owner-only files (delete-on-close with a restrictive ACL
on Windows), an AEAD with a random in-memory key per file and nonces that never
repeat, only sealed cold blocks spilled, plaintext buffers zeroized, and its
own byte cap.

### 5.10 Untrusted input

Every bound holds when the output is hostile:

| Input | Bound |
|---|---|
| Combining-mark floods | 30 marks per cell, so at most 31 scalars per unit |
| One endless line | segments of 65,536 cells or 256 KiB of text; the line cap in rows bounds the line |
| Attribute churn | the block seals at 256 KiB of attributes and links |
| Stray spacers | the block seals at 128 KiB of layout frame |
| Unique OSC 8 links | the per-pane budget and the 4,096-byte URI cap; table bytes count toward the block cap |
| Incompressible text | frames stored raw, never larger than raw plus the header |
| Irregular lines | encoded until their first column change, then rows; bounded by the line cap |
| Lines that stay open | never promoted whole; a column change hands the hot pass a carry shorter than one row |
| Many combining marks in view | the view window holds rows, not blocks; the cache stays at 2 MiB |
| Decoder input | only blocks Kettle wrote, in memory, but every varint, length, kind, table index and UTF-8 boundary is checked; a block that fails reads as blank rows and fails a debug assertion |
| Lock hold | encoding a row on the scroll path, sealing at most 64 KiB, decoding a few blocks per view move, promoting at most `pull + H` or `lines + H` rows, and a column change's pass over layout frames (section 7.3) |

The codec has no `unsafe` code and uses `lz4_flex`'s safe encoder and decoder.

### 5.11 Where it lives

The store belongs in the vendored `alacritty_terminal`, at the `Storage`
layer. `display_offset`, selection, vi mode, the graphics and row journals,
`history_origin`, rendering and eviction accounting already live there and
must agree on what a row is, and reflow belongs to `grid/resize.rs`. Building
the store in `kettle-core` over an unchanged grid would split the `Line` space
at alacritty's ring.

- `grid/cold/`: `codec.rs` (format 2), `shape.rs` (layout records to the
  numbers a resize needs), `rewrap.rs` (section 5.3), `reference.rs` (the
  grid's reflow loop for irregular lines), `store.rs` (blocks, index, states,
  links, caches, view window, arena).
- `Storage` keeps a cold store only for grids of `Cell`; other grids keep all
  history in the ring, so the generic grid and its tests work unchanged.
- `grid/rows.rs` holds the row calls of section 5.7.
- [vendor/README.md](../../vendor/README.md) records every change to the
  vendored crate.

### 5.12 Dependencies

`lz4_flex` (MIT, pure Rust, safe encode and decode). zstd compresses smaller
but decodes slower and is a C dependency, so it is left out.

### 5.13 Behaviour changes

None visible: rows, row counts, document rows, the view, marks, placements and
selections are what the grid without the store gives. One accounting detail
differs. When history is cleared (`CSI 3J`, reset, a lower line cap), the
grid's ring keeps the cleared rows' cells, and so their OSC 8 link charges,
until it reuses those rows; the store releases them at once. Under a nearly
exhausted link budget, Kettle may then accept a link it would have refused.

## 6. Complexity

`L` is the number of history lines, `T` their text bytes, `S` the screen plus
hot ring, `X` the lines that store a state.

| Workload | Rows only | Cold store |
|---|---|---|
| History memory | `O(L * cols)` | `O(T / ratio + X)`, never above rows at any size |
| Printing | `O(L)` | `O(L)` |
| Column change | `O(L * cols)`, eager, with a large transient peak | `O(S * cols + L)`: a layout recount, nothing allocated per line |
| Search | rows in time-budgeted slices | the same scheduler, decoding cold rows as it goes |
| Scrolling into cold history | `O(rows)` | `O(rows)` plus a few block decodes per view move |
| Copy all history | `O(L * cols)` cells | `O(L * cols)` decoded rows, streamed |

## 7. Validation

The tests below run in `just vendor-parser-check`, except the
performance-lane ones, which are ignored by default;
[Vendor coverage](../testing/coverage.md#vendor-coverage) gives the commands
and [Fuzzing](../testing/fuzzing.md) the fuzz targets.

### 7.1 Differential test

`grid/cold_tests.rs` drives two full `Term`s on the same random and scripted
input, one with the cold store (hot rings of a few rows, caps from one cell
up) and one keeping all history in the ring. After every step it compares
every row cell for cell, `history_size`, `history_origin`, `display_offset`,
the cursor, the OSC 8 link charge, the promotion bounds and the counters of
what each resize decoded. The random input covers printing (ASCII, CJK, emoji
and their sequences, combining marks, mode 2027), SGR, erases and their
selective forms, ICH/DCH/ECH, IL/DL, scrolling, margins, autowrap and insert
mode, DECSCA and the rectangle operations, OSC 8 links, the alternate screens,
`CSI 3J`, `RIS`, resizes with and without a history pull, line-cap changes and
view scrolling. Scripted sequences add the shapes that broke earlier
versions: padded lines, erased continuation rows, DECCARA on a wide cell
alone, DCH on wrapped rows, wide characters in the last column, long completed
and open lines followed by a pull or a column change, and carries that cross
one or several blocks. CI runs a fixed seed budget; `COLD_MODEL_SEEDS` raises
it.

Other tests cover the codec round trip of every flag, colour kind, link, mark
count and unit kind; `step` and `materialize` against the reference loop on
random lines and widths; line positions past `u32::MAX`; the promotion bounds;
and history memory against the grid without the store at every size from 1 to
`H + 200` lines. The `cold_codec` and `cold_decode` fuzz targets check the
round trip and that the decoder fails closed on arbitrary bytes, and the
`term` target runs the cold store with tiny caps.

### 7.2 Size corpora

`bench_corpus_bytes_per_line_ceilings` prints 100,000 lines of each corpus at
120 columns and checks the store's bytes per line against a ceiling 20% above
the figure the test lists. [Performance](../PERFORMANCE.md) has the
results.

| Corpus | Output |
|---|---|
| `c31` | the benchmark's 100-character filler line |
| `log100` | 100-character log lines with timestamps, levels and ids |
| `random100` | 100 random printable ASCII characters |
| `source` | the vendored crate's Rust sources |
| `ls_color` | coloured `ls` output |
| `compiler` | coloured compiler diagnostics |
| `truecolor` | Rust sources with 24-bit syntax highlighting |
| `cjk` | 40 CJK ideographs |
| `emoji` | 40 emoji |
| `emojiseq` | 40 multi-codepoint emoji sequences |
| `combining` | 80 letters each with a combining accent |
| `links_ls` | `ls` output where every name is a unique OSC 8 link |
| `links_repeat` | diagnostics linking to a pool of 20 URLs |
| `hostile_sgr` | a new foreground and background colour on every cell |
| `hostile_links` | 25 unique long links per line |
| `padded` | short words padded with typed spaces to 110 cells |
| `bshape` | 130 random letters, then an erased continuation row |
| `deccara_wide` | CJK words with DECCARA bold on the first wide cell only |
| `readline_dch` | wrapped lines edited by DCH, so every line is irregular |
| `cjk_wrap` | a letter then 150 CJK ideographs, wrapping at a wide character |

Unique links dominate their corpora: link strings stay uncompressed so the
OSC 8 budget stays exact, and they still cost less than rows did.

### 7.3 Column-change ceilings

`bench_cold_pass_1m_and_10m` times the cold pass alone, 120 to 77 columns, at
1M lines and at 10M (ten distinct copies of the 1M-line blocks, so they share
no cache), on six corpora: `c31`, `log100`, `source`, `cjk`, `deccara_wide`
and `emojiseq`. It allows 50 ms at 1M and 500 ms at 10M for text, and 300 ms
and 3 s for emoji sequences, which are slowest because every cluster has its
own run in the cell map. It also checks that no ordinary cold line was
decoded. Other ignored tests time a full-grid width change at 1M lines and
check what each one decoded, by cause.

Two optimizations are held in reserve should a ceiling ever be missed: a
per-block histogram of narrow-only line lengths, which would make those lines
cost O(distinct lengths) per block, and splitting the pass across blocks onto
worker threads.

## 8. Limits

- `scrollback-bytes` still sets a line cap from the full-width estimate; it
  does not count resident bytes.
- Search decodes cold rows under the terminal lock. Blocks are immutable, so a
  later search could clone their `Arc`s and scan text frames off the lock.
- Copying whole cold lines goes row by row.
- Link strings are not compressed (about 176 bytes per unique link).
- An irregular line stays as rows after its first column change instead of
  being encoded again.
