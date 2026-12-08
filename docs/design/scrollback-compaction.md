# Compact scrollback storage

Status: implemented for 6.0.0 (2026-12-02) — three-tier compact scrollback
storage, lazy column-change reflow, differential and scaling tests, 1-hour
fuzzing (`cold_codec`, `cold_decode`, `term`), and C31 benchmark validation are
complete; remaining follow-ups (resident-byte `scrollback-bytes` accounting,
off-lock cold-text search, whole-line copy fast path, compressed link strings,
and re-encoding rewrapped irregular lines) are deferred as later work (see
[scrollback-compaction-plan.md](scrollback-compaction-plan.md)).

Design history: revision 1 (2026-11-30) went to an independent review, which
kept the architecture and asked for four changes before implementation: exact
row counts, a path from cold history back to the screen, a measured print path,
and one hard bound on attribute and link data. Revision 2 (2026-12-01) made
those changes, checked the result with a differential model against the vendored
grid, and closed four additional review gaps:

- promotion is bounded by rows, and long or open lines are never moved
  whole (section 5.5);
- whole-line numbers are 64-bit (section 5.2);
- the view window copies rows and the cache pins nothing (sections 5.7 and
  5.8);
- the resize check is a measured ceiling (sections 7.3 and 9).

Note: The sections below are preserved as the original design specification
and pre-implementation baseline for 6.0.0; see
[Scrollback row storage](../architecture/terminal-core.md#scrollback-row-storage) and
[PERFORMANCE.md](../PERFORMANCE.md) for the implemented architecture and
measured results.

This document proposes how Kettle should store, reflow and search scrollback
history so that memory, resize and search scale with what the user looks at,
not with how much history a pane holds. It covers a source survey of six other
terminals, Kettle's current design and every place that depends on it, the
proposed design, the model and prototype measurements, risks, tests and a
staged plan. The milestone specifications are in
[scrollback-compaction-plan.md](scrollback-compaction-plan.md).

## 1. Summary

Kettle keeps every history row as alacritty `Cell`s of 24 bytes. A plain
100-character line costs about 2,480 bytes, a 1,000,000-line history about
2.4 GB, and a resize rewraps every row (1.2–2.8 s at 1M lines, leaving about
4.2 GB resident afterwards). Terminals built on VTE keep the same history in
about 20 bytes per line; Ghostty in about 48.

The proposal:

- **Three tiers.** The screen and a bounded hot ring of the newest history
  rows stay ordinary `Row<Cell>`s, compacted exactly as today, so history
  never costs more than today at any size. Older history is cold: logical
  lines encoded as UTF-8 text, a cell map and interned attribute runs, in
  blocks of three LZ4 frames with one hard size cap.
- **Exact lazy reflow.** A cold line keeps the form it was written in and,
  only when it needs one, a few integers of state. A resize recounts every
  cold line's rows from its layout record by the same greedy rule the grid's
  reflow applies; rows are rebuilt only when something reads them. After any
  sequence of output, resizes, evictions and clears, every row, row count,
  document row, display offset and link charge equals what today's eager grid
  holds (section 5.3). A differential model checked this against the vendored
  grid on 1.2 billion operations, and this revision's resize rules on 227
  million more (section 7.1).
- **Resize.** A column change steps every cold line from its layout
  record. If the newest line is still open, its cold part hands the grid's
  reflow loop a carry shorter than one row and stays cold. Only a suffix of
  rows moves back into the hot ring: at most the rows a taller pane pulls
  plus the ring's minimum, or the screen plus that minimum after a widening.
  No resize promotes a whole line, however long (section 5.5).
- **Print path.** Rows leave the hot ring into the encoder from their
  compact form. With the real encoder in the vendored grid, Kettle printed
  the C31 W1 payload of 1M lines in half the candidate's time, because the
  history no longer grows to 2.4 GB of rows. That prototype's ring did not
  compact rows. M5 keeps compaction and runs the gate again. The encoder
  needs no worker thread (section 5.6).
- **Caps.** A block seals at 64 KiB of text, 256 KiB of attributes and links,
  128 KiB of layout or 4,096 records, and exceeds a cap only by the row that
  reached it. Links stay the cells' own allocations, inside the existing
  per-pane OSC 8 budget. The decoded-block cache is a hard 2 MiB per pane.
  The view window holds its own copies of rows and pins no block. Section
  5.8 bounds all read memory per pane.
- **Reads.** The viewport and its card band are decoded into ordinary rows
  before the frame, so per-frame readers stay unchanged. Deep readers move to
  two primitives, a row-end cursor and a row visitor (section 5.7).
- **Memory limit.** For 6.0 the line cap stays exactly as it is; history
  simply costs far less per line. Counting resident bytes is later work.
- **No disk spill.**
- **Where.** Inside the vendored `alacritty_terminal` grid, at the `Storage`
  layer, so the signed `Line` space, `history_origin`, `display_offset`,
  selection and the graphics journal keep one meaning.
- **Numbers.** A single line can exceed `u32::MAX` cells, so every
  whole-line position and count is 64-bit (section 5.2).

Measured on the Linux host the scaling benchmark used (i9-10900K), single
core except the last row, against Kettle's vendored grid (section 7):

| | Today | Proposed |
|---|---|---|
| Benchmark filler line (100 chars) | 2,464 B | **7.2 B** |
| Synthetic log line (100 chars) | 2,464 B | 47.3 B |
| Random printable ASCII (100 chars) | 2,464 B | 101.4 B |
| Kettle's Rust sources, `cat` | 864 B | 13.2 B |
| 24-bit syntax highlighting | 1,080 B | 26.6 B |
| CJK, 80 cells | 1,984 B | 121.4 B |
| Lines padded with typed spaces | 2,704 B | 5.6 B |
| Recount rows after a resize, 1M lines | full reflow, 1.2–2.8 s | 15–44 ms for text, 242 ms for emoji sequences (layout frames only) |
| The same, 10M lines | — | 0.14–0.41 s for text, 2.4 s for emoji sequences |
| Scan all cold text, 1M filler lines | — | 10 ms (10 GB/s) |
| W1 print, 1M lines, the whole terminal | 1.42 s | 0.70 s (print-path prototype) |

## 2. The problem

Measured at 1M history lines of 100 characters on a Linux host (Ubuntu 26.04,
i9-10900K), the PSS of each terminal plus any history files it held in the
session's tmpfs:

| Terminal | Bytes per history line | Reflow at 1M lines (shrink / grow) | Search for the oldest line |
|---|---|---|---|
| Kettle | 2,480 | 1.21 s / 2.63 s | 8.7 s |
| GNOME Terminal, Ptyxis, Terminator (VTE) | 20–21 | 0.08–0.16 s / 0.07–0.12 s | not shown within 60 s |
| Konsole | 1,680 | 0.23 s / 0.22 s | not measured |
| Ghostty | 48 | 0.60 s / 0.37 s | not shown within 60 s |

Kettle also grew from 2.4 GB to 4.2 GB resident after one shrink and grow,
because reflow builds every history row at full width before compacting it
again, and the allocator keeps the freed heap.

The 100-character benchmark line is a 9-digit counter, a space and 90
characters cut from a 37-character alphabet repeated, at one of 97 offsets.
It compresses unusually well (section 3.1), so the 20 and 48 B/line figures
are best cases for those designs, not typical ones. This document reports
every number against several payloads for that reason.

## 3. Survey of other terminals

Read from source, not built or run: VTE 0.84.0, Ghostty 1.4.0, kitty master
(2026-12-01), WezTerm main (2026-11-29), Konsole 25.12.3 and Windows Terminal
main (2026-12-01). Paths are relative to each project's repository.

| | History storage | Bytes per plain 100-char line | Reflow | Search over old history |
|---|---|---|---|---|
| VTE | Hot ring of cells; frozen rows in 3 unnamed temp files (UTF-8 text, 24 B row records, 26 B attribute-change records), LZ4 per 64 KiB block, AES-256-GCM | 125 B before compression, ~20 B on the benchmark payload, ~60 B for prose, ~111 B for random text | Eager over all history, but rewrites only the row index | Per paragraph, newest first, rebuilds cells for each row, on the main thread |
| Ghostty | One linked list of fixed-size pages, 8 B cells, full-width rows; idle history pages LZ4-compressed in RAM | 808 B raw at 100 columns; ~33–48 B compressed on the benchmark payload, ~300 B on random text | Eager over all pages, decompressing everything | Dedicated thread, one page per lock acquisition, decodes compressed pages into a temporary buffer |
| kitty | Ring of 12 B cells in 2,048-line mmap segments; optional text-only pager ring | 1,201 B at 100 columns | Eager, about 2× peak memory | None built in; history is piped to `less` |
| WezTerm | `Line` per row; most rows in `ClusteredLine` form: text `String` + attribute runs | ~384–416 B; ~3.3 KB for 20 truecolor runs | Eager over all history | 1,000-row chunks over the stored text, under the terminal lock |
| Konsole | In RAM: 16 B per cell plus a 12 B line index (fixed size); unlimited mode: plaintext temp files | ~1,690 B | Eager, rebuilds only the line index | Decodes all history into one string per search |
| Windows Terminal | One arena of rows sized to the window width (UTF-16 text + column offsets), attribute runs | 576 B at 100 columns, whatever the content | Eager, copies into a new buffer (2× peak) | ICU regex over every row, under the write lock |

### 3.1 VTE (GNOME Terminal, Ptyxis, Terminator)

- **Storage.** `Ring` (`src/ring.cc`, `src/ring.hh`) keeps a power-of-two
  window of writable rows as `VteCell`s (20 B: `cell.hh:156-170`). When a row
  leaves that window, `Ring::freeze_row` (`ring.cc:287-387`) appends it to
  three streams created in `Ring::Ring` (`ring.cc:72-75`):
  - text: UTF-8 of each cell, fragments (right halves of wide characters)
    omitted, `\n` after each hard line end;
  - rows: a `RowRecord` per row (`ring.hh:125-132`; 24 B with padding):
    text and attribute offsets, width, `is_ascii` and `soft_wrapped` bits;
  - attributes: a `CellAttrChange` (26 B plus the hyperlink's `id;uri`) only
    when attributes change (`ring.cc:331-349`).
- **Compression and encryption.** `VteFileStream` (`src/vtestream-file.h`)
  stacks three layers. The "snake" maps offsets onto 64 KiB file blocks; the
  "boa" compresses each block with `LZ4_compress_default` (`:785-817`, stored
  raw if it does not shrink) and encrypts it with AES-256-GCM using a random
  per-stream key that never leaves memory (`_vte_boa_init`, `:846-875`), with
  IV = (offset, overwrite counter) so no IV repeats. Files are opened with
  `O_TMPFILE|O_EXCL`, mode 0600, with no name (`_vte_mkstemp`,
  `src/vteutils.cc:38-89`). Without GnuTLS the blocks are LZ4 plaintext.
- **Why about 20 B per line.** A plain 100-character line is 101 B of text
  and 24 B of row record before compression: 125 B. The row records compress
  to about 6 B (consecutive records differ only in their offsets), tmpfs page
  rounding of the 64 KiB slots adds about 4 B, and the text must compress
  about 10× to reach 20 B. LZ4 has no entropy coder, so that ratio needs a
  repetitive payload such as the benchmark's; prose compresses about 2×
  (about 60 B/line) and random text not at all (about 111 B/line). Nothing
  grows per line in RAM: resident memory is the writable window and two
  64 KiB buffers per stream, about 0.5 MB. The history is disk-backed; it
  counted as memory in the benchmark only because the temp directory was
  tmpfs.
- **Reflow.** `Ring::rewrap` (`ring.cc:1192-1483`) is eager over all
  history, but it writes only a new row stream; text and attributes are never
  rewritten. Paragraphs that fit, or that are pure ASCII, are rewrapped
  arithmetically without reading text (`ring.cc:1338-1392`). That is why it
  takes 0.07–0.16 s at 1M lines.
- **Search.** `Terminal::search_find` (`src/vte.cc:11345-11410`) walks
  paragraphs synchronously on the main thread, thaws every row back into
  cells and re-encodes it for PCRE2, with no chunking or cancellation.
- **Lessons.** Split text from attributes; keep the row index derived from
  line widths; compress large blocks. Do not re-materialize cells to search.

### 3.2 Ghostty

- **Storage.** One `PageList` (`src/terminal/PageList.zig`) of fixed-size
  pages (about 388 KiB on x86-64) holds screen and history. Cells are a packed
  8 B `u64` and rows an 8 B header (`src/terminal/page.zig:2175`, `:2046`);
  every row stores all columns. Styles, graphemes and hyperlinks are interned
  per page.
- **Compression.** `src/terminal/compress/Page.zig` LZ4-compresses whole
  history pages in RAM and releases their physical memory, keeping the
  mapping. It starts 250 ms after output stops (`src/renderer/Thread.zig`),
  so during a long print, and after every resize, history is raw: about
  1.28 GB for 1M lines at 159 columns. An ASCII cell is 2 nonzero bytes of 8,
  which suits LZ4; the benchmark payload compresses to about 33 B per row,
  random text to about 300.
- **Reflow.** `PageList.resizeCols` (`PageList.zig:1343-1585`) rewrites every
  row into new raw pages, decompressing everything first, while holding the
  renderer mutex.
- **Search.** A dedicated thread (`src/terminal/search/Thread.zig`) walks
  history newest first, one page per lock acquisition, decoding compressed
  pages into a temporary buffer (`search/sliding_window.zig:552-579`). A
  "next" request before the first match is found does nothing
  (`search/screen.zig:837-853`), which is why the benchmark never saw the
  oldest of 1M lines.
- **Lessons.** Compress whole blocks in RAM; search without restoring pages.
  Compress at write time, not on idle, or memory peaks during exactly the
  floods that need it least.

### 3.3 kitty

- **Storage.** `HistoryBuf` (`kitty/history.c`) is a ring of 12 B `CPUCell`s
  (`kitty/line.h:61-94`) plus one attribute byte per line, in 2,048-line
  anonymous mmap segments. Styles, combined characters and hyperlinks are
  per-screen tables whose garbage collection scans all history
  (`kitty/screen.c:2885-2980`). Nothing is compressed. An optional pager ring
  keeps evicted lines as UTF-8 with SGR (about 105 B per line), disabled by
  default.
- **Reflow.** `rewrap` (`kitty/resize.c:340-375`) copies every history line
  into a new `HistoryBuf` at the new width; old and new coexist.
- **Search.** None built in: `search_scrollback` serializes all history to
  ANSI text and pipes it to the pager (`kitty/window.py:2920-2947`).
- **Lessons.** A text ring for old history works; its lazy rewrap
  (`pagerhist_rewrap_to`, `history.c:730-777`) is the right idea.

### 3.4 WezTerm

- **Storage.** `Screen.lines` is a `VecDeque<Line>` of physical rows
  (`term/src/screen.rs:25`). Rows usually hold a `ClusteredLine`
  (`wezterm-surface/src/line/clusterline.rs:16-42`): the row's text as one
  `String`, attribute runs of 24 B each and an optional wide-cell bitset.
  `Screen::scroll_up` converts rows leaving the screen with
  `compress_for_scrollback` (`screen.rs:690-694`). About 400 B per plain line,
  but attributes are copied per run, not interned: each truecolor or link run
  boxes 96 B, so 20 truecolor runs cost about 3.3 KB, more than Kettle today.
  Cell boundaries are not stored; every read re-segments the text into
  graphemes.
- **Reflow.** `Screen::rewrap_lines` (`screen.rs:101-191`) is eager over all
  rows and rebuilds cells for every wrapped line.
- **Search.** `LocalPane::search` (`mux/src/localpane.rs:646-843`) reads the
  stored text zero-copy in 1,000-row chunks, newest first, holding the
  terminal lock, with logical lines capped at 1,024 cells.
- **Lessons.** Text plus runs is the right shape and gives search a `&str`.
  Intern attributes, store cell boundaries explicitly, keep the wrap flag in
  the line header, and store logical lines, not rows, so reflow can be lazy.

### 3.5 Konsole

- **Storage.** The fixed-size mode (`CompactHistoryScroll`,
  `src/history/compact/CompactHistoryScroll.{h,cpp}`) keeps a
  `std::deque<Character>` of 16 B cells (`src/characters/Character.h:153-201`)
  and a 12 B line index. That explains the measured 1,680 B per line. The
  unlimited mode (`HistoryScrollFile`) writes the same cells uncompressed and
  in plaintext to unlinked temp files (`src/history/HistoryFile.cpp:82-102`).
- **Reflow.** `CompactHistoryScroll::reflowLines` (`.cpp:149-201`) rebuilds
  only the line-offset index, eagerly, and can split a double-width pair; the
  file mode reflows only the last 20,000 lines.
- **Search.** `SearchHistoryTask` (`src/SearchHistoryTask.cpp:38-206`)
  decodes the whole history into one string for every search.
- **Lessons.** Rebuilding an index instead of the cells is what makes its
  reflow fast; its plaintext disk mode is what to avoid.

### 3.6 Windows Terminal

- **Storage.** `TextBuffer` (`src/buffer/out/textBuffer.cpp:111-181`)
  reserves one arena of rows and commits it as it grows. Each `ROW`
  (`src/buffer/out/Row.hpp`) holds UTF-16 text and a column-offset table, both
  sized to the window width, plus attribute runs (`til::small_rle`) of 18 B
  `TextAttribute`s with u16 hyperlink ids. A row costs 576 B at 100 columns
  whatever it contains. History is capped by rows (16,384 by default).
- **Reflow.** `TextBuffer::Reflow` (`textBuffer.cpp:2796-3035`) copies every
  row into a new buffer at memcpy speed, with two buffers resident.
- **Search.** `TextBuffer::SearchText` (`textBuffer.cpp:3143-3197`) runs ICU
  regex over every row through a zero-copy UText adapter, under the write
  lock, and reruns after output.
- **Lessons.** Interned attribute ids and a column-offset table built at
  decode time are good ideas. Its u16 hyperlink ids wrap
  (`textBuffer.cpp:3063-3093`), and its session restore writes the whole
  buffer to disk in plaintext.

### 3.7 What the survey settles

1. Splitting text from attributes is what makes history small. Every compact
   design does it; the cell-per-column designs (Konsole, kitty, Windows
   Terminal, uncompressed Ghostty) land between 576 and 1,700 B per line.
2. Compression is what takes it from about 100 B to tens of bytes. VTE and
   Ghostty both use LZ4 on large blocks, in memory (Ghostty) or on tmpfs or
   disk (VTE).
3. Every surveyed terminal reflows eagerly over all history. The fast ones
   (VTE, Konsole) rewrite only an index. A store of logical lines whose row
   counts come from metadata can skip even that, which none of them does.
4. Searching re-materialized cells is what makes VTE and Konsole slow; search
   should read stored text.

## 4. Kettle today

### 4.1 Storage, rows and cells

The grid is the vendored `alacritty_terminal` 0.26.0 (see
[vendor/README.md](../../vendor/README.md)). `Storage<T>`
(`grid/storage.rs`) is a ring buffer of `Row<T>`; history and screen share
it, addressed by signed `Line`s (negative lines are history).

| Type | Size | Contents |
|---|---|---|
| `Cell` | 24 B | `c: char` (4), `fg: Color` (4), `bg: Color` (4), `flags: Flags` (u32, 4), `extra: Option<Arc<CellExtra>>` (8) |
| `CellExtra` | 40 B + 16 B `Arc` header | `zerowidth: Vec<char>` (at most 30 marks), `underline_color: Option<Color>`, `hyperlink: Option<Hyperlink>` |
| `Hyperlink` | 8 B | `Arc<HyperlinkInner { id: String, uri: String }>`; every OSC 8 open allocates one |
| `Row<Cell>` | 40 B | `inner: Vec<Cell>`, `occ`, `compact_len` |

`Color` is `Named` (29 values), `Indexed(u8)` or `Spec(Rgb)`. `Flags` carries
SGR bits and Kettle's additions: `WRAPLINE`, `WIDE_CHAR`, `WIDE_CHAR_SPACER`,
`LEADING_WIDE_CHAR_SPACER`, `PROTECTED` (DECSCA and ISO protection),
`PARTIAL_WRAPLINE` (wraps under left/right margins), `DRAWN` (a printed cell,
so copying keeps typed spaces), `BLINK`, `GRAPHEME` (a mode 2027 cluster
start) and `OVERLINE`.

History rows are already compact: a row that scrolls into history drops the
run of default cells that ends it
([Scrollback row storage](../architecture/terminal-core.md#scrollback-row-storage)). A
100-character line in a wider pane therefore stores 101 cells: 2,424 B of
cells and a 40 B `Row`, 2,464 B before allocator rounding, about 2,480 B as
measured. Cells with combining marks, an underline colour or a link add a
56 B `CellExtra` (shared by the cells of one link) and the marks or strings.

### 4.2 Kettle features that depend on history rows

- **Scrollback byte budget.** `scrollback-bytes` (64 MB per pane by default)
  is converted to a line cap by `scrollback_line_bytes`
  (`crates/kettle-core/src/term.rs`): 24 B × columns + 64 per line, every
  line counted at full width. OSC 8 links are charged separately to a
  per-pane `HyperlinkBudget` whose limit is the same `scrollback-bytes`
  (each link: id + URI + 128 B; URIs over 4,096 bytes are refused, as are
  links past the budget). A link's charge returns when the last cell holding
  it is dropped.
- **Session restore.** `restore::snapshot_from`
  (`crates/kettle-core/src/restore.rs`) saves at most 10,000 physical
  rows of the primary grid, newest first, as `[sgr_text, wrapped,
  [[end, grapheme]…], [[start, end]…]]` (text with SGR, the row's
  `WRAPLINE`, per-cell UTF-8 ends with their `GRAPHEME` flag, and DECSCA
  runs) in the `session.content` sidecar, version 2 (it still reads
  version 1), capped at 8 MiB.
  `restore::replay` feeds the rows back through the parser at the new width.
  The format is independent of the in-memory row layout.
- **Logical lines.** `grid_text` (`crates/kettle-core/src/grid_text.rs`)
  joins soft-wrapped rows (at most 16) into text plus a byte-to-column map
  for links, hints and triggers. Search's `CompiledSearch` adapter
  (`crates/kettle-core/src/search.rs`, `materialize_chunk`) builds haystacks
  of at most 256 rows, 64 KiB and 262,144 cells per logical line; the find
  bar runs such slices within an 8 ms budget per event-loop turn.
- **Selection and copy.** `Selection::to_range` runs every frame through
  `RenderableContent::new` and caches its range per `Grid::revision`;
  Semantic and Lines selections walk across rows without bound. Copy
  (`selection_to_string`, `cells_within`) reads every
  selected cell, with a 16 MiB cap.
- **OSC 8 links.** `links_with_cwd` (`crates/kettle-core/src/links.rs`) scans
  viewport rows and uses `Arc` pointer equality on the URI as a fast path,
  falling back to string equality up to 4,096 bytes.
- **kitty graphics.** Unicode placeholders are cells holding U+10EEEE with up
  to 4 diacritics in `zerowidth`, the image id in `fg` and the placement id in
  the underline colour (`placeholder_cells_from_term`, scanned per frame over
  the viewport). Placements are anchored to document rows
  (`history_origin + history_size + line`) and pruned when that row is
  evicted.
- **Wide characters and combining marks.** A wide character is a
  `WIDE_CHAR` cell followed by a `WIDE_CHAR_SPACER`; one that does not fit at
  the end of a row leaves a `LEADING_WIDE_CHAR_SPACER` there. Each cell keeps
  at most 30 combining marks (`MAX_ZEROWIDTH_PER_CELL`).
- **Wrapping.** `WRAPLINE` on a row's last cell joins it to the next row;
  `PARTIAL_WRAPLINE` follows margin changes, and `clear_partial_wraps`
  (`term/horizontal.rs`) scans every history row on resize.
- **Prompt and command marks.** OSC 133 marks, command output ranges,
  correlation and image placements identify rows by document row; a column
  reflow rebases prompt marks and clears command marks and regular placements.

### 4.3 Every place that touches history rows

A full inventory found about 190 call sites (83 in the vendored engine, 54 in
`kettle-core`, 39 in `kettle-ui`, 6 in `kettle-render`, 6 elsewhere) plus
about 50 test, fuzz and drift-guard files. They fall into four groups:

1. **Counts and identity only** (about 50): `history_size`, `topmost_line`,
   `display_offset`, `history_origin` and document-row arithmetic in prompt
   and command marks, image placements, search tokens, the graphics and row
   journals, restore boundaries, scrollbars and the control API. They need
   exact physical-row counts at the current width and a monotonic origin,
   nothing else.
2. **Per-frame viewport readers**: `PaneSnapshot::capture_with_card_marks`
   (the viewport plus 13 rows either side for media cards),
   `RenderableContent`, link scanning, placeholder scanning, accessibility
   text, hint detection and trigger snapshots. They read only rows near the
   viewport, by `grid[point]` and `&Row`.
3. **Deep readers**: copy and Select All, `screen_text_of` and
   `rows_text_bounded` (control API, up to 10,000 rows), `restore::snapshot`,
   search (`materialize_chunk`, `row_wraps`, chunk bounds, context
   characters), Semantic, Lines and bracket selection expansion, vi motions,
   `hints::selection_at`, accessibility `new_output` (up to 200 rows), the
   reflow boundary walks in `restore.rs`, `command_marks::rest_of_row`, and
   `kettle-ui`'s control-API byte preflights.
4. **Writers**: scrolling into history and compaction (`Grid::scroll_up`,
   `compact_new_history`, `Row::recycle`), eviction (`update_history`,
   `clear_history`, `reset`), reflow (`grow_columns`, `shrink_columns`,
   `settle_rows`), `clear_partial_wraps`, and two writes to the newest
   history row (`Line(-1)`) when a wide character is overwritten or a
   rectangle operation clears a leading spacer.


## 5. Design

### 5.1 Tiers

| Tier | Holds | Representation | Size |
|---|---|---|---|
| Screen | the visible lines | `Row<Cell>`, full width (unchanged) | screen |
| Hot ring | the newest history rows | `Row<Cell>` as today: compacted as they enter history, with `Row::recycle` and spare rows | at most `H = max(4 × screen lines, 256)` rows |
| In flight | rows handed to the encoder worker and not yet in a sealed block (only with the worker, section 5.6) | the same `Row<Cell>`s, read-only | ≤ 1,024 rows |
| Cold blocks | everything older | encoded records in sealed, LZ4-compressed blocks | the line cap |
| Open block | the records being added | the same encoding, uncompressed | one block |
| View window | cold rows near the viewport while scrolled back | its own decoded `Row<Cell>` copies at the current width; no block is pinned | viewport + 16 rows each side |
| Decoded-block cache | recently decoded blocks | decompressed frames | 2 MiB per pane, hard (LRU) |

Rows leave the hot ring one at a time, in order, when it is full: each row
that scrolls past `H` goes to the encoder at once. The encoder appends it to
the open record of its logical line; a row without `WRAPLINE` closes the
line. A line that is still being written can therefore have older rows cold
and newer rows hot; the store calls it *open*. The hot ring absorbs
everything that writes to history: the engine's two writes to `Line(-1)`
(clearing a leading spacer when a wide character is overwritten), and
reflow of recent rows.

### 5.2 Encoding (format 2)

A **block** is immutable once sealed and holds *records*. A record is one
segment of a logical line: whole rows, at the width the block was written
at. Each block has:

- an index entry, uncompressed: first line id, record count, live record
  range, the width, rows at the current width, each frame's sizes, the codec
  id and the epochs of section 5.5;
- a **text frame**: each unit's scalars as UTF-8 (a cell's character, then its
  combining marks; a spacer whose character is a space contributes nothing),
  and `\n` after a record that ends its line. A record that continues
  (a segment cut) adds nothing, so a line's text is one run and the frame is
  directly searchable;
- a **layout frame**, per record: a header byte (trivial cell map, one
  attribute run, continues, tail fields present), the cell count or the cell
  map, and two tail fields. This is all a resize reads;
- an **attribute frame**: the block's table of interned attributes
  (foreground, background, flags, underline colour, link index, and whether
  the cell has empty extra storage), then per record its attribute runs;
- a **link table**: the cells' own `Hyperlink` allocations, deduplicated by
  pointer, each with a count of the live lines that use it (section 5.8).

The cell map is a run-length list of *units*, each with a kind and the
number of scalars it stores:

| Kind | Cells | Meaning |
|---|---|---|
| narrow | 1 | any cell that is not one of the kinds below |
| wide | 2 | a `WIDE_CHAR` cell and the spacer printing leaves after it (implied) |
| wide-alone | 1 | a `WIDE_CHAR` cell whose spacer differs from the implied one (for example after DECCARA on the wide cell only); the spacer is the next unit, so the pair still counts two cells |
| leading spacer | 1 | a `LEADING_WIDE_CHAR_SPACER` at the end of a written row, kept with its attributes |

The two tail fields, usually absent, are what the review found missing:

- **trailing empty cells**: stored cells after the last cell that is not
  `GridCell::is_empty` (typed spaces carry `DRAWN` and are stored, but the
  grid's reflow drops them; tabs and protected blanks likewise);
- **extra rows**: rows at the written width beyond `max(1, ceil(cells /
  width))`, so a line whose continuation row was erased (`CSI 2K`) keeps that
  row.

Interior rows of a line are stored in full; the last row drops its trailing
`Cell::default()` cells. `WRAPLINE` at the end of each row but the last is
implied. Everything else, including `DRAWN`, `GRAPHEME`, `PROTECTED`,
`PARTIAL_WRAPLINE`, `BLINK`, `OVERLINE`, every SGR bit, combining marks,
underline colours and kitty placeholder cells, round-trips exactly.

A segment is cut at a row boundary once it reaches 65,536 cells or 256 KiB of
text, and when its block seals. Segment boundaries do not change rewrap: a
line's segments are rewrapped as one line (section 5.3).

**Number widths.** Fields inside one record fit 32 bits, since a segment
holds at most 65,536 cells, and they are stored as varints: cell counts, map
run lengths and the tail fields. A block's row count fits 32 bits as well. A
whole line's numbers do not. The line cap counts rows, and `scrollback =
infinite` allows 10,000,000 of them, so one line at 500 columns can hold
5 × 10⁹ cells, and narrowing it to two columns makes 2.5 × 10⁹ rows before
the cap truncates. In memory, every whole-line position, count and
intermediate sum is a `u64`: `d`, `n`, `k0`, the state's `h`, `k` and `l`,
the positions in `alive`, the display-offset sums and the per-block row
prefix sums. Arithmetic on them is checked where an input could make it
overflow. The decoder fails closed on a record whose counts do not add up.
The side table stores states as varints, so the stored form stays as
compact as before.

### 5.3 Cold-line semantics: exact, lazily evaluated

Cold lines rewrap exactly as today's eager reflow would have rewrapped them,
over any sequence of resizes, trailing blanks included. Hot rows keep
today's code, and the legacy grid stays usable as a test oracle.

**Coordinates.** A line's written cells, minus the leading spacers at
written row ends, are its *reflow cells*; positions below are in them, and
cells past the stored ones are `Cell::default()`. `n` is the end of the last
non-empty cell and `d` the number of stored reflow cells, both from the
layout record.

**One function.** `next(pos, w)` is where the row that starts at `pos` ends at
width `w`: `pos + w`, or one less when the cell at `pos + w - 1` is a
`WIDE_CHAR` (that row then ends with a leading spacer). It is the grid's
wrap rule, cell by cell. The recount, the state step, the decoder and the
display-offset attribution all derive from it; the decoder asserts that it
builds exactly the rows the recount counted.

**State.** Each line has a state `(h, k, l, alive)`, all 64-bit (section
5.2):

- `h`: where the line starts (rows evicted from the front of the oldest
  line, section 5.4); 0 for every other line;
- `k`: rows at the current width;
- `l`: cells at and past `l` are default (trailing blanks that a narrowing
  cut); unbounded unless cut;
- `alive`: printed leading spacers still in place (below).

A line whose state is the *natural* one stores nothing: `h = 0`, nothing cut,
`k` = the rows that cover `[0, n)` (at least one), no surviving spacers. The
recount computes it from the layout record. Only these lines store a state:

| Line | Why | Stored |
|---|---|---|
| Its last written row is blank (an erased continuation row) | `k` exceeds the natural count until a resize merges the blank row away | `k` |
| Typed trailing spaces, after a narrowing cut them | the cut is permanent, as in the grid | `l` |
| Printed leading spacers, after a widening kept one | the grid keeps the original cell (with its attributes) when a pulled row ends exactly on it | the spacers' positions |
| The oldest line, after the line cap evicted some of its rows | | `h` |

The store keeps these states in a per-block side table, out of the
immutable frames, and drops an entry when a later resize makes the line
natural again.

**Narrowing `w → c`.** Let `p` be the start of the old last row and
`e = max(p, n)`. The grid carries the tail of each old row that is shorter
than `c` into the next one, so it rebuilds the last old row from `a`, the
first new row start greater than `p - c`. (With wide characters two new
starts can fall within `c` of `p`; the row containing `p` is not the right
one.) If `e <= a + c`, the line ends in that row: `k' = index(a) + 1`,
`l' = min(l, a + c)`. Otherwise its rows run to `e`: `k'` = rows covering
`[h, e)`, `l' = e`. No printed spacer survives a narrowing.

**Widening `w → c`.** Let `s` be the start of the new row that contains
`p`, and `t = next(s, c)`. If `s = p`, or the old last row fits in the new
row (`p + w <= s + c`), then `k' = index(s) + 1` and nothing is cut.
Otherwise the last row's remainder `[t, p + w)` survives only if it holds a
non-empty cell: `k' = index(s) + 2` if `e > t`, else `k' = index(s) + 1` and
`l' = min(l, t)`. A printed spacer survives where a new row ends with a
spacer before the same wide character.

**Irregular lines.** A line is irregular when a layout flag sits where
printing and reflow never put one: `WRAPLINE` anywhere but the end of a
wrapped row (DCH and ICH move it; readline uses DCH on wrapped command
lines), a leading spacer elsewhere or not followed by a wide character, or a
wide character without its spacer. The grid's reflow can merge such a line
with the next one. The encoder detects this in the same pass that encodes
the row. The codec is total, so an irregular line stays encoded, flagged in
the side table; a column change decodes it and rewraps it with a port of the
grid's own loop, together with the line after it, merging them when the grid
would, and keeps the result as rows. After its first column change an
irregular line costs what it costs today. Irregular lines are rare: about
1.8% of lines in the model's deliberately adversarial mix, and none in
section 7.2's corpora except the one built from DCH edits.

**Open lines.** The newest cold line can be open: its last cold row wraps
into the first hot row. Its cold part ends at `e`, the end of its last cold
row. A leading spacer that ends that row means the first hot cell is wide.
The cell map records that spacer, so the shape knows the wide cell at `e`
without reading the hot row. A column change steps the cold part as above,
up to `e`, and stops:

- narrowing keeps the rows that start before `a`, the first new row start
  past `e - c`. The cells `[a, e)` are the carry: the grid's loop holds them
  in `buffered` and puts them in front of the first hot row;
- widening keeps the new rows that end at or before `e`. The row still being
  filled, `[g, e)`, is the carry: the grid's loop pulls the first hot row
  into it. One case needs care. When a pull takes all of the last old row
  except its leading spacer, the new row is full and the spacer stays
  behind as a one-cell row, so the first hot row is pulled into that row.
  The carry is then the spacer alone. A second case arises once the line
  stores cells past `e`, after a carry or a promotion cut: if the first of
  them is wide, a new row of `c - 1` cells can end exactly at `e`. The grid
  ends that row with its leading spacer only when it pulls the first hot
  row in, so the row is still being filled and is the carry, not a kept
  row.

The carried cells leave the line (`l` becomes `a` or `g`) and go to the hot
pass (section 5.5). A carry is always shorter than one row.

**Display offset.** The grid moves the view by the rows a reflow adds or
removes below it, per original row. Lines wholly below the view add
`k' - k`, lines wholly above add nothing, and only the line under the view's
bottom edge needs the per-row rule. The store attributes rows the same way:
a narrowing pushes each new row while processing the old row from whose
carried tail the new row starts; a widening drops an old row when its
remainder after the pull is empty, which the store finds by running the
pull loop on row lengths alone. (A printed leading spacer that a pull stops
before survives as a one-cell row, so the next old row is the one dropped.)
For that one line, the store sums the rule over its old rows below the view
as it walks them, without keeping a per-row list, because a line can hold
millions of rows.

**Checks.** Section 7.1 lists the review's shapes and what the model found.
Every shape the review listed rewraps exactly:

| Case (100 lines each) | Widths | Rows, grid | Rows, model (cold + hot) | Cold lines | Storing a state |
|---|---|---|---|---|---|
| Padded to 150 cells (typed spaces) | 200 → 100 | 110 | 100 + 10 | 100 | 91 (`l`) |
| Padded to 130 cells | 100 → 120 | 110 | 100 + 10 | 100 | 91 (`l`) |
| Continuation row erased (`CSI 2K`) | 200 → 100 | 310 | 300 + 10 | 106 | 97 (`k`) |
| Continuation row erased, no resize | 200 | 210 | 200 + 10 | 105 | 95 (`k`) |
| Continuation row erased | 200 → 250 → 100 | 210 | 200 + 10 | 105 | 0 |
| DECCARA bold on a wide cell alone | 200 → 50 | 210 | 200 + 10 | 105 | 0 |
| Plain 100 characters | 200 → 100 | 110 | 100 + 10 | 100 | 0 |

Lines that store no state after a resize were hot during it and were encoded
at the new width afterwards.

### 5.4 Coordinates and eviction

The grid keeps its signed `Line` space. History rows are the cold rows
(every cold line's `k`) followed by the in-flight and hot rows. A deque of
per-block row counts, with an offset so dropping the oldest block is O(1),
gives prefix sums; `Line` to (block, line, row) is a binary search over
blocks and a walk over one block's records.

- `history_size` is the exact number of rows at the current width.
- `history_origin` advances by exactly the rows removed. The line cap
  evicts rows, not lines: when it cuts into the oldest line, that line's
  `h` moves past the evicted rows, as the grid does today.
- `display_offset` and selections are unchanged: they are counted in rows.
- Evicting a whole block frees it; a block keeps a live record range, so
  partial eviction at its front and promotion at its back are O(1).

### 5.5 Resize

`Grid::resize_pulling_history` becomes:

1. **Promote for the pull.** When the pane grows taller, `grow_lines` takes
   `pull = min(added lines, history_pull)` rows from the newest end of
   history. If the hot rows number fewer than `pull + H`, move the newest
   `pull + H - hot` cold rows into the hot ring first.
2. **Clear partial wraps** (every resize, as today): bump the store's
   partial-wrap epoch, so blocks sealed before it drop `PARTIAL_WRAPLINE`
   when decoded, and clear the flag in the open block's attribute table in
   place.
3. **Lines**: `grow_lines` / `shrink_lines` as today on the screen and hot
   ring.
4. **Columns**, when the width changes `w → c`:
   1. Seal the open block.
   2. **Cold pass**, oldest line first: step every cold line (section 5.3)
      and add its display-offset attribution for rows below the view. Runs
      of irregular lines go through the reference loop. The newest cold
      line can be open, and the grid's loop carries state from its last
      cold row into the first hot row. The pass stops there and returns that
      state as the *carry* (section 5.3, open lines): fewer than `c` cells,
      never a line.
   3. **Hot pass**: today's loop over the hot ring and screen, started from
      the carry, as if it had just processed the cold rows. Its two
      count-based checks, the padding that fills the screen and the rows
      available above the cursor, count the cold rows at the new width
      (`rows_above`), which the cold pass has just computed.
   4. Rebuild the prefix sums. Truncate to the line cap from the oldest end,
      counting rows exactly into `forget_oldest_rows`. Clamp
      `display_offset` as today.
   5. **Promote for the screen.** A widening can merge hot rows until fewer
      than `lines + H` remain, leaving cold rows under the screen. Move the
      newest `lines + H - hot` cold rows, now at the new width, into the
      hot ring.

**Promoting rows.** Promotion moves rows, not lines: whole lines from the
newest end while they fit in what is left to move, then the last rows of the
next line. Rows at the current width are what the grid holds, so cutting a
line between two of them is exact. The cut line becomes open: its state
keeps the rows that stay cold, `l` moves to the end of its last cold row,
and its link counts drop for links that only the moved rows used. Promotion
takes records from the end of their block (shrinking the live range; an
empty block is freed). It moves at most `pull + H` rows in step 1 and
`lines + H` in step 4.5, however long the lines are. The `H` margin
matters: without it a pull can empty the ring and leave a cold row at
`Line(-1)`, where the print path writes (the model found this).

**An open line grows again** when its rows leave the hot ring after a cut or
a carry. The store re-encodes its last live record up to the end of the cold
rows, at most one segment (65,536 cells), then appends the new rows as
usual. Its earlier records stay. Its state keeps `h`, counts the new rows in
`k`, lifts `l`, and records the leading spacers of the new rows in `alive`.
The model instead re-encodes the whole line from its rows, which is exact
because the grid's future depends only on its rows. The in-tree
differential test (M5, M6) checks the product's record-level form.

No resize promotes a whole line because it is long, open or irregular. An
open line's cold rows stay cold, and only the carry crosses into the hot
pass. An irregular run that reaches the newest line is rewrapped by the
reference loop, which hands over its own loop state the same way. The model
checks this on lines of up to 2,992 rows (section 7.1).

`settle_rows` compacts the hot ring's history rows as today and never
touches cold rows; `clear_partial_wraps` no longer scans cold history.
Kettle never resizes a grid to one column (`TermSize` clamps to two). If
the engine is asked to, it promotes all cold history and lets the grid's
one-column rules apply.

The cold pass is history-wide: `history_size` must be exact after a column
change, and it is a sum over every cold line. For ordinary lines it reads
layout frames only. It decodes no cells and builds no rows for them, and it
allocates nothing per line. The only cells it decodes are the carry's,
fewer than one row at the new width, and those of irregular runs. A carry
can span several blocks: a block boundary can fall anywhere in an open line,
and a block the attribute or layout cap seals early holds few cells. The
pass decodes each block the carry overlaps, one at a time through the cache,
and no other. Section 7.3 measures the pass at 1M and
10M lines. Making it lazy per block would need row counts that are not
yet known, both for the cap's truncation and for the view. The pass therefore
stays eager.

### 5.6 Print path and the encoder

The hot ring is today's ring with its history capped at `H` rows. Rows
entering history are compacted as today (`compact_new_history`,
`Row::recycle`, spare rows), so up to `H` rows of history cost exactly
what they cost today. When the ring is full, `scroll_up` hands each row that
leaves it to the encoder before the rotation reuses it. The encoder reads
the row's stored cells in their compact form. A row that does not wrap may
store fewer cells than the width, and its missing cells are all default. A
wrapping row ends in `WRAPLINE`, so compaction never shortens it.
Encoding is one pass over the stored cells with an ASCII fast path, then a
cheap seal (LZ4 of at most 64 KiB of text) every few hundred lines.

Revision 2 removed compaction from the ring. A short history then cost more
than today: `seq` output at 190 columns took about 4.6 KB per line in a
full-width ring against about 0.2 KB as compact rows, up to about 1.2 MB
more per pane below `H` rows. Keeping compaction removes that cost.

**Print gate.** The C31 W1 workload (1,000,000 and 100,000 lines of the
100-character filler, history raised to 1,000,100 lines, `scrollback-bytes =
0`), printed by the fixture shell into a maximized window; the time between
the shell's start and end stamps. Both arms are built the same way from the
same commit, one with the encoder on the scroll path, and run interleaved
under the harness's quiet-host gate (one-minute load under 2, foreign CPU
under 0.5 cores). The encoder passes on the parser thread if its median is
within 5% of the candidate's at both sizes. It passed by a wide margin: the
median fell by about half at both sizes (section 7.4), because the candidate's
print grows a 2.4 GB history (allocating, faulting in and compacting a million
rows) while the encoder path keeps a bounded ring of about 1 MiB and appends a
few bytes per line. The prototype's ring skipped compaction. With compaction
kept, each row entering history is compacted as the candidate does today,
and the history still stays bounded. M5 runs the gate again on that design,
with the margin of the −51% measured here.

**Encoder worker.** Not required: the encoder passed the gate on the parser
thread (section 7.4), so M5 does not build it. It is specified here so that it
can be added without changing M5's structure if a later measurement regresses.
The design:

- **Thread.** One encoder thread per process, shared by all panes, fed by a
  bounded queue. It never takes the terminal lock.
- **Hand-off.** Rows leaving the hot ring move (they are not copied) into the
  pane's in-flight tier, in batches cut at line ends or 256 rows, as
  `Arc<[Row<Cell>]>`; the ring takes replacement rows from a pool the worker
  refills with the batch's emptied rows. The worker keeps each pane's open
  block, encodes batches into it in order, seals, and returns sealed blocks
  with the batch sequence number they complete.
- **Readers.** In-flight rows are read-only `Row<Cell>`s, addressed like hot
  rows; `Index<Line>`, `row_end`, `visit_rows`, search and copy read them
  as rows. A batch leaves the in-flight tier only when the block holding its
  last row is installed, so every row is readable at every moment.
- **Installing.** Under the terminal lock, at the next scroll or frame, the
  pane installs returned blocks in sequence order.
- **Backpressure and memory.** In flight is capped at 1,024 rows and 8 MiB of
  cells per pane. At the cap the parser thread encodes the oldest batch
  itself, with the same code, instead of waiting, so memory stays bounded
  and output never stalls on the worker.
- **Resize, clear, reset.** A column change first waits for the pane's
  queue to drain (bounded by the cap; the worker needs no lock, so waiting
  under the terminal lock cannot deadlock), then proceeds as section 5.5.
  Clear history and reset bump an epoch: queued batches are dropped and
  results from an older epoch are discarded.
- **Eviction.** The line cap evicts from the oldest end: cold, then in
  flight (a batch keeps a skip count), then hot.

### 5.7 Access paths

- **Rendering.** `scroll_display`, `scroll_to_point`, `vi_goto_point`,
  `resize_pulling_history` and output arriving while scrolled back all take
  `&mut Grid`; they decode the rows the viewport needs, plus 16 rows each
  side (the 13-row card band and the 16-row reach of
  `hints::selection_at`), into the view window before returning.
  `Index<Line>` serves those rows like hot ones, so `display_iter`,
  `RenderableContent`, `PaneSnapshot::capture_with_card_marks`, link and
  placeholder scanning, hints and accessibility text work unchanged. The
  view window owns copies of its rows and pins nothing. To fill it, the
  store gets each block it needs from the decoded-block cache, or decodes the
  block into scratch, then copies the rows out. The cache may keep or drop
  that block afterwards. As the view moves, rows already in the window stay,
  so scrolling by one row decodes at most one more row's block.
- **Fallback.** `Index<Line>` on any other cold row decodes into an
  append-only arena owned by the grid (behind `UnsafeCell`, so `Grid` is
  `!Sync`; it is only used under the terminal mutex), cleared on the next
  `&mut` access. It exists for callers not yet converted; debug builds count
  it and tests fail if a deep reader uses it. It holds at most `lines + 32`
  rows: a further read gets a blank row and is counted, and debug builds
  assert. `IndexMut` on a cold row never
  happens when the promotion rule holds (engine writes reach only
  `Line(-1)`); it is a debug assertion, and release builds promote down to
  that row.
- **Deep readers** use two primitives:
  - `row_ends(line)`: a cursor over rows, newest or oldest first, yielding
    `RowEnd { wraps, leading_spacer, clear }` from the index and layout
    records without decoding text. `clear` is answered from metadata for
    rows past a line's last non-empty cell and decoded only for lines with
    interior blank rows. Search chunk bounds, `soft_wraps`, Lines selection,
    restore boundaries and vi paragraph motions use it.
  - `visit_rows(lines, direction, f)`: builds rows at the current width one
    at a time into one scratch row, from the block's frames (cached, or one
    scratch decode), and stops when `f` returns `Break`. Newest-first walks
    keep the row starts of one segment (at most 128 KiB). Copy, the control
    API, session snapshots (newest first), accessibility output,
    `rest_of_row` and Semantic expansion use it. Bulk readers do not insert
    into the shared cache.
- **Search.** Unchanged in 6.0: the find bar's time-budgeted scheduler runs
  over `visit_rows`. Off-lock scanning of cold text frames is later work
  (section 10).
- **Selection.** `Selection::to_range` already caches its range per grid
  revision.
- **Session snapshots.** `restore::snapshot_from` reads the newest rows
  through `visit_rows` and writes the same format; loading is unchanged.

### 5.8 Memory, caps and links

- **Block cap.** A block seals as soon as its text reaches 64 KiB, its
  attribute frame plus link table reaches 256 KiB (each link counted as id +
  URI + 128 B, the charge the OSC 8 budget uses), its layout frame reaches
  128 KiB, or it holds 4,096 records. It can exceed a cap only by the row
  that reached it, and one row is bounded by the width: at most 31 scalars,
  one link of at most 4,096 + 256 + 128 B, one attribute entry of at most
  25 B and about 3 B of cell map per cell. The layout cap exists for hostile
  rows. DCH and ICH can leave spacer cells, and these store no text, so a
  row of alternating stray spacers grows the cell map without growing the
  text. Ordinary output fills the text cap long before it fills the layout
  cap: the largest layout frame in section 7.2's twenty corpora is 8.2 KiB.
- **Links.** The link table holds the cells' own `Hyperlink` allocations, each
  with a count of live lines using it. Evicting or promoting a line, or
  removing the last cell of a line that uses a link, decrements the count. A
  narrowing, a head trim, a promotion that cuts a line, and a carry all remove
  cells that way. At zero the entry is dropped. The per-pane OSC 8 budget
  (`HyperlinkBudget`, limited by `scrollback-bytes`) therefore charges exactly
  the links the grid would keep, and refuses exactly the links it would
  refuse. Decoding clones the `Arc`s: no string allocation, and the pointer
  fast path in `links_with_cwd` keeps working. Link strings are not compressed
  (about 176 B per unique link); the 4,096-byte URI cap and the budget bound
  them as today.
- **Read memory**, per pane, worst case included. Nothing in it grows with
  history:
  - *View window*: at most `lines + 32` rows. Each row costs at most what
    a screen row costs: `24 × cols + 64` bytes inline, plus the cells' heap
    storage (`CellExtra` and up to 30 combining marks, at most about 192 B
    per cell).
  - *Decoded-block cache*: at most 2 MiB, LRU, with nothing pinned. A
    block that would not fit even after evicting everything else is used
    from scratch and never cached.
  - *Decode scratch*: one decoded block, holding both the temporary
    decompressed frames (the three caps — 64 KiB, 256 KiB and 128 KiB —
    plus the one row that can exceed them, about 0.5 MiB) and the rebuilt
    `Cell` array (`24 B` per cell plus any combining-mark `CellExtra` heap
    storage, with links cloned by `Arc`). For a nearly full 64 KiB ASCII
    block (about 65,536 cells plus one finishing row), the rebuilt cells
    take about 1.5 MiB (`+ 24 × cols` B), so decode scratch peaks near
    2.2 MiB (including raw frames, one row for `visit_rows`, and up to
    128 KiB of row starts for a newest-first walk) and settles near
    1.5 MiB once the raw frames drop. On hostile blocks of run-length-encoded
    stray spacers, the builder's hard cell ceiling (`2^18` cells plus one
    row) bounds the rebuilt array to about 6.3 MiB (`+ 24 × cols` B); any
    block larger than the 2 MiB cache is dropped immediately after the read.
  - *Fallback arena*: at most `lines + 32` rows; tests require it to stay
    empty.

  Take the review's case: a 300 × 100 pane scrolled into cold history,
  where every cell is an ASCII base with 30 two-byte marks. That is
  2.4 MB of text in the window. The window's 132 rows take 0.96 MB inline
  and 7.6 MB of mark storage. The screen's own 100 rows take the same per
  row for the same content. Each cold block seals at 64 KiB of text (about
  1,075 cells plus the finishing 300-cell row, about 0.3 MiB rebuilt), so
  the cache stays at 2 MiB or less and scratch peaks around 1 MiB. For
  plain ASCII text, the window takes 0.96 MB and decode scratch peaks near
  2.2 MiB (about 1.5 MiB of rebuilt cells plus raw frames and row starts).
- **History never costs more than today, at any size.** Up to `H` rows,
  history is today's compact rows, byte for byte. Past `H`, each row that
  leaves the ring is replaced by its share of a cold line, which costs less
  than the compact row it replaces (section 7.2; irregular lines cost what
  they cost today after a column change). The store's fixed overhead per
  pane comes on top: an empty index and an open block whose buffers grow
  with their content, at most 1 KiB, allocated with the first cold row. The
  saving on a few short lines covers it.
- **Against `scrollback-bytes`.** The estimate charges `24 × cols + 64` bytes
  per history line and per screen row. It leaves out each cell's heap storage,
  for the screen and for history alike. Compact hot rows cost at most the
  estimate, and cold lines cost less. History therefore stays inside the
  estimate. Read memory comes on top, as a fixed amount per pane: `lines + 32`
  rows at the estimate's per-row charge, plus their cells' heap storage, which
  the estimate leaves out on screen too, plus at most 2 MiB of decoded-block
  cache and one block's transient decode scratch (about 2.2 MiB peak for
  plain ASCII, bounded by the builder's cell ceiling on hostile spacer
  blocks). M4 (counting resident bytes, later) will count it.
- **Limit.** The line cap (`scrollback`, and the `scrollback-bytes` estimate
  that `effective_scrollback_lines` turns into a line count) is unchanged for
  6.0. Resident memory per line falls from about 2.5 KB to the figures of
  section 7.2, so the cap binds as before and memory stays far below the
  estimate.
- Nothing allocates per cold line: lines live in blocks. The hot ring
  allocates as today, up to `H` rows. A resize allocates nothing
  proportional to history.

### 5.9 Disk spill: no

Kettle should not spill history to disk.

- **Privacy.** Terminal output carries secrets: tokens, keys, customer data.
  Anything on disk can outlive the process in backups, snapshots, crash
  collection, forensic images or worn flash blocks. VTE shows the minimum
  for doing it safely (an unnamed `O_TMPFILE`, mode 0600, AES-256-GCM with a
  random per-file key held only in memory, never-reused nonces); even then,
  the plaintext still sits in heap buffers and swap.
- **No need.** At 3–50 B per typical line, 1M lines take 3–50 MB, inside the
  default 64 MB budget. Spill only matters for tens of millions of lines of
  high-entropy output.
- **No benchmark gain.** VTE's spill counted as memory in the benchmark,
  because its temp directory was tmpfs. Compression is what made it small.
- **Cost.** Cross-platform temp-file semantics, disk-full handling (VTE
  silently shows empty rows), and key management are real work with real
  failure modes.

If very large histories are ever wanted, an opt-in spill should follow VTE's
hygiene: unnamed or immediately unlinked files with owner-only permissions
(and `FILE_FLAG_DELETE_ON_CLOSE` with a restrictive ACL on Windows); an
AEAD (`ring`'s AES-256-GCM or ChaCha20-Poly1305, already a dependency) with a
random key per file held only in memory; nonce = (block id, overwrite
counter), with the block's index entry as associated data; plaintext buffers
zeroized; only sealed cold blocks spilled, never hot rows or caches; and its
own byte cap.

### 5.10 Untrusted input

Every bound holds when the output is hostile:

| Input | Bound |
|---|---|
| Combining-mark floods | 30 marks per cell (existing), so at most 31 scalars per unit |
| One endless line | segments of 65,536 cells or 256 KiB of text; the line cap in rows bounds the line |
| Attribute churn (a new colour every cell) | the block seals at 256 KiB of attributes and links |
| Stray spacers (cells that store no text) | the block seals at 128 KiB of layout frame |
| Unique OSC 8 links | the existing per-pane budget and 4,096-byte URI cap; table bytes count in the block cap |
| Incompressible text | frames stored raw, never larger than raw plus the header |
| Irregular lines (stray wrap flags) | encoded until their first column change, then rows at today's cost; bounded by the line cap |
| Lines that stay open (no newline) | never promoted whole: a column change steps the cold part and hands the hot pass a carry shorter than one row; positions are 64-bit (section 5.2) |
| Many combining marks in view | the view window holds rows, not blocks; the cache stays at 2 MiB (section 5.8) |
| Decoder input | only blocks Kettle wrote, in memory; the decoder still checks every varint, length, kind, table index and UTF-8 boundary and fails closed (a blank line and a debug assertion) |
| Lock hold | encoding a row on the scroll path; sealing at most 64 KiB; decoding for the view at most one block per row it brings in (a few blocks for ordinary text); promotion at most `pull + H` or `lines + H` rows; a column change's history-wide pass reads layout frames only (section 7.3) |

The codec has no `unsafe` code and uses `lz4_flex`'s safe encoder and
decoder. The fallback arena (section 5.7) is the store's only interior
mutability.

### 5.11 Crate boundaries and API

The store belongs in the vendored `alacritty_terminal`, at the `Storage`
layer: `display_offset`, selection, vi mode, the graphics and row journals,
`history_origin`, `RenderableContent` and the eviction accounting already
live there and must agree on what a row is, and reflow belongs to
`grid/resize.rs`. Building it in `kettle-core` over an unchanged grid would
split the `Line` space at alacritty's ring.

Shape of the patch:

- `grid/cold/`: `codec.rs` (format 2), `shape.rs` (layout records to the
  numbers a resize needs), `rewrap.rs` (`next`, `step`, `materialize`,
  attribution), `reference.rs` (the port of the grid's reflow loop for
  irregular lines), `store.rs` (blocks, index, states, links, cache);
- `Storage<T>` gains a `HistoryStore` implemented by the cold store for
  `Grid<Cell>` and by a no-op store for the test grids, so the generic grid
  and its tests keep working;
- `Grid::{row_ends, visit_rows}` (first over today's ring);
- `vendor/README.md` records every change.

`kettle-core` changes its deep readers; `kettle-ui` its control-API
preflights; `kettle-render` nothing.

### 5.12 Dependencies

`lz4_flex` 0.11 (MIT, pure Rust, `safe-encode` and `safe-decode`). zstd was
measured in revision 1 (smaller, but slower to decode and a C dependency)
and is left out.

### 5.13 Behaviour changes

None visible: rows, row counts, document rows, the view, marks, placements and
selections are what the grid gives today. One accounting detail changes: when
history is cleared (`CSI 3J`, reset, a lower line cap), the grid's ring keeps
the cleared rows' cells, and so their OSC 8 link charges, until it reuses
those rows; the store releases them at once. Under a nearly exhausted link
budget, Kettle may then accept a link that it would have refused.

## 6. Complexity targets

`L` is the number of history lines, `B` the number of blocks (about
`L / 650` for 100-character lines), `S` the screen plus hot ring, `T` the
history's text bytes, `X` the lines that store a state.

| Workload | Today | Target |
|---|---|---|
| W1 memory | `O(L × cols)`: 2,480 B per line | `O(T / ratio + X)`: section 7.2's figures; never above today at any history size (section 5.8) |
| W1 print | `O(L)`, 1.40 s at 1M lines | `O(L)`, within 5% of today (section 5.6) |
| D1 defaults (10,000 lines) | about 25 MB of history | under 1 MB |
| W2 search for the oldest line | 1,000-row slices in an 8 ms budget per turn | the same scheduler over `visit_rows` |
| W3 reflow | `O(L × cols)` eager, 1.2–2.8 s at 1M, 4.2 GB resident after | `O(S × cols + L)`: a layout recount, no transient memory; 15–44 ms at 1M text lines (section 7.3) |
| W4 long lines | `O(bytes)` | `O(bytes)`; per-segment decode bounds |
| W5 CJK, emoji, marks | `O(cells)` | `O(cells)` |
| W6 many tabs | per-pane screen and history | the hot ring and an empty store per pane |
| W7 paste, W8 images | unaffected | unaffected; document rows stay exact |
| Scrolling into cold history | `O(rows)` | `O(rows)` plus a few block decodes per frame |
| Copy all history | `O(L × cols)` cells | `O(L × cols)` decoded rows, streamed |

## 7. Validation

### 7.1 Differential model

A scratch crate outside the workspace runs two vendored `Term`s on the same
input:

- **the oracle**, unchanged;
- **the model**, whose oldest history rows are blank placeholders, with a
  model of the store owning their content. Legacy code runs the model's
  screen and hot rows, compaction included, exactly as the design keeps it
  doing, and the store encodes rows from their compact form. The store does
  the rest: encoding with format 2 into capped blocks, the state table,
  row-exact eviction with head trims, row-suffix promotion, the
  column-change step with its display-offset attribution, the open line's
  carry, partial-wrap epochs, irregular lines and joins, and per-line link
  liveness.

The only additions to the model's copy of the grid are test hooks: add and
remove rows at the oldest end of history, read the line cap, set the view,
drop the ring's row cache, reach the primary grid while the alternate
screen is up, and start the column reflow loop from a carry with the cold
rows' count (`rows_above`).

Each run picks random sizes (2–220 columns, 1–40 lines), a line cap (3 to
3,000 rows), a hot bound (1–64 rows), block and segment caps from one cell
upward or the product's, and an OSC 8 budget, then applies random operations:
printing (ASCII, CJK, emoji and their sequences, combining marks, mode 2027
on and off), SGR colours and underlines, `EL`/`ED` (and their selective
forms), `ICH`/`DCH`/`ECH`, `IL`/`DL`, `SU`/`SD`, cursor movement, tabs,
`DECSTBM` and `DECSLRM` margins, `DECAWM` and insert mode, `DECSCA`,
`DECSACE` with `DECCARA`/`DECRARA`/`DECFRA`/`DECERA`/`DECSERA`/`DECCRA`, `RI`,
`DECALN`, OSC 8 links, the alternate screens (47, 1047, 1049), `CSI 3J`,
`RIS`, resizes of rows and columns (with and without a limited history pull,
and occasionally to one column), line-cap changes and view scrolling. Some
sequences are scripted: padded lines, erased continuation rows, DECCARA on a
wide cell alone, DCH on a wrapped row, wide characters into the last column,
a wide paragraph followed by scrolling into history and a resize, a
completed line several times longer than the hot rows and the screen
followed by a small height pull, and an open line as long (sometimes made
irregular by DCH on one of its wrapped rows) followed by a column change.
The model asserts that a resize promotes at most `pull + H` rows before the
lines change and `lines + H` after the columns change, and that every carry
is shorter than one row.

After every operation it requires that every history and screen row of the
oracle equal the model's (cell for cell: character, marks, colours, flags,
underline colour, link), and that sizes, `history_origin`, `display_offset`,
the cursor and, where link ids are explicit, the OSC 8 budget's charge
match; that placeholders were never written; that every cold line decodes to
exactly its recounted rows; and that document rows anchored like prompt
marks and placements resolve to the same row content. Every encoded block is
decoded and compared with what went in, and its layout fields with the
encoder's.

Results. Revision 2's rules, with whole-line promotion, showed no
difference of any kind:

- 491 million operations on the Linux host in one hour, 16 threads: 773,840
  runs of 400 operations at up to 80 columns, then 85,976 runs of 1,500
  operations at up to 220 columns;
- 719 million operations on a development laptop in 40 minutes.

Over these runs the store encoded 567 million lines (984 million records
checked against what went in), stepped 344 million lines through column
changes (21 million of those changes with the view in cold history),
promoted 354 million lines, trimmed the head of the oldest line 84 million
times, cut trailing blanks 6.2 million times, kept 310,000 printed spacers
through widenings, held 821,000 lines with more rows than their content
needs, and rewrapped 9.8 million irregular lines, 502,000 of which merged
with the next line.

This revision's rules (row-suffix promotion and the carry, section 5.5),
on their final code, also showed no difference of any kind:

- 84 million operations on the Linux host in 20 minutes, 16 threads:
  163,391 runs of 400 operations at up to 80 columns, then 7,531 runs of
  1,500 operations at up to 220 columns;
- 143 million operations on the development laptop in 15 minutes.

Over these runs, 1.59 million height pulls met a newest cold line longer
than the pull plus the hot rows. 1.89 million column changes met an open
newest line longer than the screen plus the hot rows, and 201,000 more met
one that was irregular. The cold pass handed the hot pass 8.3 million
carries, 16,600 of them a lone leading spacer. Lines reached 2,992 rows.
No resize promoted more than 39 rows before a pull or 92 after a widening.

What the model found while the design was revised, each now fixed in
sections 5.3–5.5:

- A narrowing rebuilds the last old row from the first new row start past
  `p - c`, not from the row containing `p`; with wide characters they differ
  (wrong cut length and display offset).
- A widening keeps a printed leading spacer, with its attributes, when a
  pulled row ends exactly on it, so the state carries surviving spacers.
- A widening that stops a pull just before a printed leading spacer keeps
  the old row as a one-cell remainder and drops the next one: the
  display-offset attribution must follow the pull loop.
- A pull can empty the hot ring and leave a cold row at `Line(-1)`, which
  the print path writes; promotion keeps `H` rows.
- The open newest line's cold part hands the grid's loop a carry. Two
  details of the carry came out of the model:
  - an open line's cold part can end with a leading spacer, which makes the
    first hot cell wide, so the layout record has to say so;
  - a widening that pulls all of an old row except its leading spacer leaves
    that spacer as a row, and the first hot row is pulled into it.

  Revision 2 promoted the whole open line instead, which is unbounded for
  long lines.
- Lines with stray layout flags merge with the next line on reflow (hence
  section 5.3's irregular lines).
- Cleared history's link charges (section 5.13).

Each fix was checked by putting the defect back. The model reports all
twelve reintroduced defects within 11,100 seeds of the final code. Seven
are earlier fixes that still apply. Five belong to the row-suffix and carry
rules:

- dropping the carry;
- dropping the spacer-only carry;
- not marking the wide cell at an open line's end;
- leaving out `rows_above`;
- promoting whole lines.

What the model does not cover: the in-grid implementation itself (tiers
behind `Index<Line>`, the view window, the arena), the worker, selections and
vi mode, kettle-core's readers, and byte-budget eviction.

### 7.2 Size

Bytes per history line at 120 columns, 100,000 lines per corpus, product
caps. "Today" is the grid's structural cost (`Row`, cell buffer, each
`CellExtra` and link strings, before allocator rounding). "Store" is every
byte the store holds for the corpus: compressed frames, link allocations,
index entries and the rows of irregular lines.

| Corpus | Today | Store | Text (raw) | Irregular lines | Blocks | Largest block | Largest attribute frame |
|---|---|---|---|---|---|---|---|
| `c31` | 2,464 | 7.2 | 101.0 | 0 | 155 | 4 KiB | 0 KiB |
| `log100` | 2,464 | 47.3 | 101.0 | 0 | 155 | 30 KiB | 0 KiB |
| `random100` | 2,464 | 101.4 | 101.0 | 0 | 155 | 64 KiB | 0 KiB |
| `source` | 864 | 13.2 | 34.3 | 0 | 53 | 31 KiB | 2 KiB |
| `ls_color` | 2,260 | 91.2 | 92.5 | 0 | 141 | 63 KiB | 13 KiB |
| `compiler` | 795 | 10.8 | 31.5 | 0 | 48 | 22 KiB | 13 KiB |
| `truecolor` | 1,080 | 26.6 | 45.3 | 0 | 70 | 46 KiB | 29 KiB |
| `cjk` | 1,984 | 121.4 | 121.0 | 0 | 185 | 64 KiB | 0 KiB |
| `emoji` | 1,984 | 80.7 | 161.0 | 0 | 246 | 32 KiB | 0 KiB |
| `emojiseq` | 4,544 | 147.2 | 441.0 | 0 | 671 | 21 KiB | 0 KiB |
| `combining` | 6,784 | 3.1 | 241.0 | 0 | 368 | 0 KiB | 0 KiB |
| `links_ls` | 3,622 | 1449.6 | 93.9 | 0 | 556 | 258 KiB | 14 KiB |
| `links_repeat` | 826 | 40.8 | 31.5 | 0 | 48 | 84 KiB | 18 KiB |
| `hostile_sgr` | 2,464 | 1369.5 | 101.0 | 0 | 610 | 219 KiB | 256 KiB |
| `hostile_links` | 11,336 | 9208.6 | 101.0 | 0 | 3,447 | 262 KiB | 7 KiB |
| `padded` | 2,704 | 5.6 | 111.0 | 0 | 170 | 3 KiB | 0 KiB |
| `bshape` | 2,984 | 116.9 | 121.0 | 0 | 185 | 62 KiB | 0 KiB |
| `deccara_wide` | 1,984 | 52.9 | 121.0 | 0 | 185 | 28 KiB | 3 KiB |
| `readline_dch` | 1,720 | 1458.5 | 10.5 | 99,981 | 33 | 64 KiB | 3 KiB |
| `cjk_wrap` | 7,392 | 208.4 | 452.0 | 0 | 690 | 29 KiB | 1 KiB |

- The benchmark filler takes 7.2 B (7.2 MB in all) per line at 1M lines.
- Padded lines and erased continuation rows cost nothing extra until a
  resize gives some of them a stored state (about 8–12 bytes each).
- Unique links are dominated by their allocations, kept uncompressed so
  that the OSC 8 budget stays exact; they are still below today.
- Irregular lines (`readline_dch`, every line of which is edited by DCH) are
  measured here as rows, today's cost; the store keeps them encoded until
  their first column change, so this is an upper bound.
- `bshape` prints random letters, which do not compress; its erased rows cost
  nothing.
- A block can exceed the 256 KiB attribute and link cap only by one row
  (`hostile_links`: 262 KiB).

### 7.3 Speed

Single core, i9-10900K, quiet host. Throughputs are per byte of stored text.
The encode column is the scratch codec reading cells through `Row`'s
iterator from a grid's compacted history; the print path reads them as a
slice (below).

| Corpus | Lines | Encode ns/line | Encode MB/s | Decode Mcells/s | Text scan GB/s | Recount ms per 100k lines, run-streamed |
|---|---|---|---|---|---|---|
| `c31` | 1M | 640 | 158 | 118 | 9.95 | 1.50 |
| `log100` | 1M | 841 | 120 | 181 | 3.03 | 4.44 |
| `random100` | 100k | 643 | 157 | 188 | 17.23 | 1.40 |
| `source` | 100k | 520 | 66 | 374 | 3.05 | 1.50 |
| `ls_color` | 100k | 1,269 | 73 | 168 | 3.35 | 1.40 |
| `compiler` | 100k | 462 | 68 | 426 | 3.41 | 1.40 |
| `truecolor` | 100k | 900 | 50 | 267 | 2.79 | 1.50 |
| `cjk` | 1M | 826 | 147 | 167 | 14.23 | 1.78 |
| `emoji` | 100k | 1,131 | 142 | 154 | 2.77 | 1.70 |
| `emojiseq` | 1M | 3,046 | 145 | 25 | 3.24 | 24.22 |
| `combining` | 100k | 3,523 | 68 | 24 | 16.97 | 1.70 |
| `links_ls` | 100k | 4,314 | 22 | 48 | 4.35 | 1.80 |
| `links_repeat` | 100k | 557 | 57 | 374 | 3.45 | 1.50 |
| `hostile_sgr` | 100k | 13,816 | 7 | 36 | 13.37 | 1.60 |
| `hostile_links` | 100k | 14,140 | 7 | 20 | 7.11 | 2.20 |
| `padded` | 100k | 655 | 169 | 163 | 9.21 | 1.60 |
| `bshape` | 100k | 828 | 146 | 308 | 9.06 | 1.60 |
| `deccara_wide` | 100k | 1,090 | 111 | 153 | 2.40 | 3.10 |
| `readline_dch` | 100k | 290 | 36 | 1485 | 18.15 | 0.73 |
| `cjk_wrap` | 100k | 3,502 | 129 | 128 | 2.47 | 4.17 |

- **Encoding** runs on the scroll path, one pass per row with an ASCII fast
  path. In the vendored grid, with `Row`'s cells as a slice, the whole
  print path (parser and grid) of the filler took 546 ns per line with the
  encoder against 918 ns for the candidate (median of 11 alternating rounds of
  1M lines on the same host); the slice loop is what M3 specifies.
- **Resize**: see the history-wide pass below.
- **Search** decompresses and scans cold text at the rates above; the regex
  engine, not storage, sets the pace.

**The history-wide pass of a column change.** The pass recounts every
natural cold line at the new width, streamed from the layout frames run by
run, with no shape and no allocation per line. Before the timing, the bench
checked the run-streamed count against the position-list count on every
line of every corpus, at widths 2, 3, 7, 77, 119, 121 and 200. The 10M
figure recounts ten distinct copies of the 1M-line blocks, so they do not
share cache. The legacy grid of 10M lines would need about 25 GB, so these
corpora were not printed at 10M. Timings are from the reference host, at
120 → 77 columns:

| Corpus | 1M lines | 10M lines | Layout parse alone, 1M | Revision 2's per-line shapes, 1M |
|---|---|---|---|---|
| `c31` | 15.0 ms | 141 ms | 7.5 ms | 25.0 ms |
| `log100` | 44.4 ms | 411 ms | 23.7 ms | 67.0 ms |
| `source` | 15.2 ms | 147 ms | 7.4 ms | 24.8 ms |
| `cjk` | 17.8 ms | 177 ms | 9.0 ms | 205.1 ms |
| `deccara_wide` | 30.4 ms | 302 ms | 14.7 ms | 186.9 ms |
| `emojiseq` | 242.2 ms | 2,356 ms | 135.7 ms | 627.9 ms |

The pass is linear in history. Decompressing and parsing layout frames
takes about half of it. Emoji sequences are the slowest corpus because
every cluster has its own run in the cell map. These figures set the
ceilings that M6 and M8a test on the reference host:

- text, including CJK and DECCARA-wide: 50 ms at 1M lines and 500 ms at
  10M;
- emoji sequences: 300 ms at 1M and 3 s at 10M.

For comparison, today's eager reflow takes 1.2–2.8 s at 1M lines. Two
optimizations are left out of 6.0 and kept in reserve should a ceiling be
missed:

- a per-block histogram of the lengths of narrow-only lines, which would
  make those lines cost O(distinct lengths) per block;
- splitting the pass across blocks onto worker threads.

Neither is needed to meet the ceilings above.

### 7.4 Print gate

Both arms are built the same way from `261d545aa`. The second has the encoder
of section 5.6 on the scroll path: a fixed ring of `max(4 × lines, 256)` rows
without compaction, where each row leaving the ring is encoded into LZ4 blocks
and nothing is read back. Section 5.6 now keeps compaction on the ring, and M5
measures that design. The arms ran interleaved, six countable runs each per
size, under the harness's gate (the worst accepted phase saw 0.41 cores of
foreign CPU).

| Size | Candidate, median (min–max) | With the encoder | Change | Gate (≤ +5%) |
|---|---|---|---|---|
| 1,000,000 lines | 1.419 s (1.367–1.497) | 0.698 s (0.672–0.709) | −50.8% | pass |
| 100,000 lines | 0.154 s (0.144–0.168) | 0.073 s (0.072–0.083) | −52.7% | pass |

- Resident memory 5 s after the 1M-line print: 2,404 MiB for the candidate,
  48.5–49.3 MiB for the prototype, which holds the blocks but not yet the
  index, line states or link counts.
- In process (parser and grid only, 1M lines, 11 alternating rounds on the
  same host): 918 ns per line for the candidate, 546 ns with the encoder.
- The prototype cannot read cold rows back, so its search and resize phases
  in the same runs say nothing about the design.
- The encoder worker is therefore not required. M5 keeps the encoder on the
  parser thread and must pass this gate again with the full store and
  compaction kept on the hot ring.

## 8. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| A reflow case the model has not generated | a misplaced row, mark or placement | the model ships as an in-tree differential test against the legacy grid (M6) and keeps running in fuzzing; irregular content falls back to the grid's own loop |
| Print path slower than today | W1 print regresses | the gate of section 5.6, run again in M5 with compaction kept on the hot ring (the prototype without it measured −51%); the worker is specified |
| Per-frame work while scrolled back | frame time grows | view window filled in `&mut` paths and kept as the view moves; `to_range` cached |
| `Index<Line>` gains a tier check | every cell read and screen write pays a compare | one predictable branch on the row index; the print gate and M5's acceptance include it |
| Lock hold time | stalls while sealing, promoting or recounting | 64 KiB blocks; promotion bounded by `pull + H` or `lines + H` rows; the history-wide recount reads layout frames only and has a measured ceiling (section 7.3) |
| Link-heavy output | about 176 B per unique link, uncompressed | bounded by the existing per-pane budget; compressing link strings is later work |
| Irregular lines in volume | today's memory for those lines after a column change | bounded by the line cap; re-encoding them after rewrap is later work |
| Large patch on a vendored crate | upgrade cost | self-contained `grid/cold/` module behind a trait; documented in `vendor/README.md` |
| Session snapshot reads cold rows | save takes longer | at most 10,000 rows, newest first, decoded per line |

## 9. Tests

- **Codec**: round trip of arbitrary row sequences at the written width
  (every flag, colours of each kind, underline colours, links, marks up to
  30, wide and wide-alone cells, leading spacers, empty extra storage); a
  `cold_decode` fuzz target on arbitrary bytes that must neither panic nor
  allocate beyond the frame size; layout-only fields against a full scan.
- **Rewrap**: for random lines and width sequences, `step` and
  `materialize` against the reference loop on that line, and the recount
  against `materialize(...).len()`; `step_open` and its carry against the
  reference loop on open lines; a line built from runs that passes
  `u32::MAX` cells (section 5.2).
- **Promotion**: a completed line many times longer than `H` followed by a
  one-row pull moves at most `1 + H` rows; an open line as long, cut by a
  pull or carried through a column change, then extended, reads back
  exactly.
- **Differential grid**: the model of section 7.1 moved in tree: a grid with
  the cold store (tiny hot ring, tiny caps) against one without it, under
  random operations, comparing rows, sizes, origin, offset, cursor and link
  charges after every step. It runs in CI with a fixed seed budget and in
  the fuzzing lane without one.
- **Session restore**: `snapshot_from` writes byte-identical sidecars with and
  without the cold store.
- **Scaling** (performance lane): 10k, 100k and 1M lines; growth exponent
  under 1.1 for print, memory and search; bytes-per-line ceilings per
  corpus.
- **Resize** (performance lane): the history-wide pass of a column change
  stays under section 7.3's ceilings at 1M and 10M lines. Store counters
  show that a column change decodes no cells and builds no rows for
  ordinary cold lines. The only work of that kind is the open line's carry
  (the blocks it overlaps, fewer than one row of cells), irregular runs and
  promoted rows.
- **Representation tests** that pin `Row::capacity` or compaction keep
  passing: hot rows keep today's compaction.
- **Memory at small histories**: panes of 1 to `H + 200` lines of `seq`
  output at 190 columns, and of 100-character lines, hold no more history
  bytes with the store than without it, except for the store's fixed
  overhead of at most 1 KiB.

## 10. Milestones

Effort is in focused engineering days. Each milestone lands on its own with
tests and a passing gate. The specifications, with files, APIs, invariants,
tests and acceptance criteria, are in
[scrollback-compaction-plan.md](scrollback-compaction-plan.md).

| # | Milestone | Effort | Depends on | Owns |
|---|---|---|---|---|
| M0 | This revision: semantics, format 2, the model, the print gate | done | — | — |
| M1 | `row_ends` and `visit_rows` over today's ring; convert the vendored deep readers | 1–2 | — | vendored `grid/read.rs` (new), `selection.rs`, `term/search.rs`, `vi_mode.rs`, `term/mod.rs` copy functions |
| M2 | Convert `kettle-core` and `kettle-ui` deep readers | 2–3 | M1's signatures | `kettle-core` `search.rs`, `grid_text.rs`, `restore.rs`, `hints.rs`, `term.rs` text helpers, `term/command_marks.rs`; `kettle-ui` `app/ctl.rs` |
| M3 | `grid/cold/`: codec (with the layout cap), shape, rewrap with 64-bit line numbers and the open-line carry, reference loop; property tests and fuzz targets; not wired in | 4–6 | — | vendored `grid/cold/*` (new), `fuzz/` |
| M5 | The store in `Storage`: hot ring capped at `H` with today's compaction, encoder on the scroll path, cold index and states, row-exact eviction, row-suffix promotion, view window of row copies, arena, clears, alternate screen, partial-wrap epoch, link counts | 8–12 | M1, M3 | vendored `grid/storage.rs`, `grid/mod.rs`, `grid/row.rs`, `grid/cold/store.rs`, `term/mod.rs` |
| M6 | Lazy reflow: the cold pass, the carry into the hot pass with `rows_above`, attribution, irregular runs, truncation counts; the differential test in tree | 5–7 | M5 | vendored `grid/resize.rs`, `term/horizontal.rs`, `grid/cold_tests.rs` (new) |
| M8a | Scaling tests, fuzz runs, docs (`ARCHITECTURE.md`, `PERFORMANCE.md`, `vendor/README.md`), a full C31 re-run | 3–4 | M2, M6 | docs, perf tests |
| Later | M4 (count resident bytes), M7 (off-lock search over cold text, copy fast path), compressed link strings, re-encoding rewrapped irregular lines, long fuzz campaigns | — | — | — |

**Parallel lanes:**

- **Wave 1, three agents at once:** M1 (vendored readers), M2 (Kettle crates,
  against M1's signatures fixed in its spec), M3 (new `grid/cold/` files and
  `fuzz/`). M1 and M3 touch `grid/mod.rs` only to add one module line each.
- **Wave 2, one agent:** M5 then M6. Both rewrite `storage.rs`, `mod.rs` and
  `resize.rs`; splitting them would conflict constantly. M2 can finish
  during wave 2.
- **Wave 3:** M8a.

Critical path: M3 → M5 → M6 → M8a, 20–29 working days, about
4–6 weeks.

## 11. Expected position

Against the six-terminal Linux field measured at 1M lines (section 2):

| Workload | Kettle today | Kettle projected | Field |
|---|---|---|---|
| W1 memory, 1M lines | 2,404 MiB (last) | about 49 MiB, measured on the print-path prototype (blocks only): process base about 35–40 MiB, hot ring at most about 1 MiB, cold history about 7 MB | GNOME Terminal 42, Terminator 64, Ptyxis 174, Ghostty 216, Konsole 1,686 |
| W1 memory, 10k lines | 64.5 MiB | about 36–40 MiB | GNOME Terminal 23, Terminator 45 |
| W2 search, 1M lines | the only terminal that showed the needle | still the only one; each scan also decodes cold rows (about 0.8 s per 1M lines at the decode rates of section 7.3) until off-lock text search (later work) | others not shown within 60 s |
| W3 reflow, 1M lines | 1.21 / 2.63 s (last) | 15–44 ms of recount for text lines, plus the hot ring and the frame | Ptyxis 82 / 73 ms, GNOME Terminal 162 / 116 ms |
| W1 print, 1M lines | 1.40 s | about 0.70 s on the print-path prototype (median of 6), ahead of Ghostty's 0.77 s if the finished store keeps that cost | Ghostty 0.77, VTE 1.17–1.23, Konsole 3.17 |
| W4–W8 | unchanged | unchanged | not addressed here |

These are projections from prototype numbers and today's measured base
memory; only a full benchmark run on the finished change can confirm them.
Compact history removes three of the largest gaps (memory per line, resize
time and the resize memory peak). It does not address the 4 MiB paste limit,
redraw cadence under full-screen updates, or the per-character cost of wide
text.
