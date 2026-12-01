# Compact scrollback storage

Status: design proposal, 2026-11-30. No product code changes yet.

This document proposes how Kettle should store, reflow and search scrollback
history so that memory, resize and search scale with what the user looks at,
not with how much history a pane holds. It covers a source survey of six other
terminals, Kettle's current design and every place that depends on it, the
proposed design, prototype measurements, risks, tests and a staged plan.

## 1. Summary

Kettle keeps every history row as alacritty `Cell`s of 24 bytes. A plain
100-character line costs about 2,480 bytes, a 1,000,000-line history about
2.4 GB, and a resize rewraps every row (1.2–2.8 s at 1M lines, leaving about
4.2 GB resident afterwards). Terminals built on VTE keep the same history in
about 20 bytes per line; Ghostty in about 48.

The proposal:

- **Three tiers.** The screen and a small hot ring of recent history stay as
  today's `Row<Cell>`. Older history becomes cold: whole logical lines
  (soft-wrapped rows joined) encoded as UTF-8 text, a run-length cell map,
  run-length attribute ids and a per-block table of interned attributes and
  hyperlinks. Lines are grouped into blocks of about 64 KiB of text. Each
  block keeps its text, its line layout and its attributes as three
  separately LZ4-compressed, immutable frames.
- **Lazy reflow.** Cold lines are stored unwrapped, at the width they were
  written. A resize reflows only the screen and the hot ring, then recounts
  each cold line's rows at the new width from the layout frame alone (no
  text or attributes are read). Rows are rebuilt at the current width only
  when something displays or reads them.
- **Reads.** The viewport, when scrolled into cold history, is decoded into a
  small window of ordinary rows before the frame, so the renderer and every
  per-frame reader stay unchanged. Deep readers (search, copy, session
  snapshots, the control API, vi motions, selection expansion) use two new
  grid primitives, `row_end` and `visit_rows`, and search reads the cold text
  frames directly, off the terminal lock.
- **Memory.** `scrollback-bytes` becomes a budget of measured resident bytes
  (hot rows, cold frames, link tables, caches), enforced by evicting the
  oldest lines.
- **No disk spill.** Compressed history fits the default budget at millions
  of lines; writing private terminal output to disk, even encrypted, adds
  risk for no benefit at these sizes.
- **Where.** Inside the vendored `alacritty_terminal` grid, at the `Storage`
  layer, so the signed `Line` coordinate space, `history_origin`,
  `display_offset`, selection and the graphics journal keep one meaning.

Prototype results on the same Linux host the scaling benchmark used
(i9-10900K), single core, against Kettle's vendored grid (section 7):

| | Today | Proposed (LZ4) |
|---|---|---|
| Benchmark filler line (100 chars) | 2,464 B | **7.0 B** |
| Synthetic log line (100 chars) | 2,464 B | 46.6 B |
| Random printable ASCII (100 chars) | 2,464 B | 101.6 B |
| Kettle's Rust sources, `cat` | 1,005 B | 13.1 B |
| Coloured compiler diagnostics | 968 B | 10.8 B |
| 24-bit syntax highlighting | 1,256 B | 26.1 B |
| CJK, 80 cells | 1,984 B | 121.8 B |
| Recount rows after a resize, 1M lines | full reflow, 1.2–2.8 s | 5.6 ms |
| Scan all cold text, 1M filler lines | — | 10 ms (9.9 GB/s) |

Every prototype block round-trips exactly to the grid's own rows on 15
corpora, and the lazy rewrap matches the grid's own reflow on 1.18M lines
across four width changes.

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
([Scrollback row storage](../ARCHITECTURE.md#scrollback-row-storage)). A
100-character line in a wider pane therefore stores 101 cells: 2,424 B of
cells and a 40 B `Row`, 2,464 B before allocator rounding, about 2,480 B as
measured. Cells with combining marks, an underline colour or a link add a
56 B `CellExtra` (shared by the cells of one link) and the marks or strings.

### 4.2 Kettle features that depend on history rows

- **Scrollback byte budget.** `scrollback-bytes` (64 MB per pane by default)
  is converted to a line cap by `scrollback_line_bytes`
  (`crates/kettle-core/src/term.rs:5902`): 24 B × columns + 64 per line,
  every line counted at full width. It does not count extras, so OSC 8 URIs
  are outside the budget.
- **Session restore.** `restore::snapshot_from`
  (`crates/kettle-core/src/restore.rs:118`) saves at most 10,000 physical
  rows of the primary grid, newest first, as `[sgr_text, wrapped,
  [[end, grapheme]…], [[start, end]…]]` (text with SGR, the row's
  `WRAPLINE`, per-cell UTF-8 ends with their `GRAPHEME` flag, and DECSCA
  runs) in the `session.content` sidecar, version 1, capped at 8 MiB.
  `restore::replay` feeds the rows back through the parser at the new width.
  The format is independent of the in-memory row layout.
- **Logical lines.** `grid_text` (`crates/kettle-core/src/grid_text.rs`)
  joins soft-wrapped rows (at most 16) into text plus a byte-to-column map
  for links, hints and triggers. Search's `CompiledSearch` adapter
  (`crates/kettle-core/src/search.rs`, `materialize_chunk`) builds haystacks
  of at most 256 rows, 64 KiB and 262,144 cells per logical line, and at most
  one bounded slice per event-loop turn.
- **Selection and copy.** `Selection::to_range` runs every frame through
  `RenderableContent::new`; Semantic and Lines selections walk across rows
  without bound. Copy (`selection_to_string`, `cells_within`) reads every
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
  (`term/horizontal.rs:4`) scans every history row on resize.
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
| Hot ring | the newest history rows | `Row<Cell>`, compact as today | `max(4 × screen lines, 256)` rows, plus at most one over-long line (below) |
| Cold blocks | everything older | logical lines in sealed, LZ4-compressed blocks | budget-bound |
| Open block | the lines being added | the same encoding, uncompressed | ≤ 64 KiB text |
| View window | cold rows near the viewport while scrolled back | decoded `Row<Cell>` at the current width | viewport + 13 rows each side |
| Block cache | recently decoded blocks | decompressed frames | ≤ 4 blocks per pane |

Rows leave the hot ring for the open block **whole logical line at a time**:
a line moves once its last row has scrolled past the hot ring's bound. The
cold store therefore always ends at a logical-line boundary, and no line
straddles cold and hot. A line longer than the segment limit (section 5.2)
moves a segment at a time.

The hot ring absorbs the cases that would otherwise churn the codec: a
program that redraws the last screenful, `clear` followed by a short scroll
back, the two engine paths that write `Line(-1)`, and reflow of recent rows.

### 5.2 Encoding

A **block** is an immutable `Arc<Block>` with:

- an index entry, kept uncompressed: first line sequence number, line count,
  physical rows at the current width, each frame's compressed and raw size,
  the codec id and a partial-wrap epoch (section 5.4);
- a **text frame**: each line's text, lines separated by `\n`. A cell
  contributes its character and then its combining marks; spacers and
  leading spacers contribute nothing. `\n` never occurs in a cell, so the
  frame is directly searchable;
- a **layout frame**, per line: a header byte (trivial cell map, single
  attribute run, width differs from the block's), the width the line was
  written at, its cell count, and a cell map when the line is not one narrow
  scalar per cell (runs of `(kind, scalars)`: narrow, wide, spacer, leading
  spacer, wide without spacer). This is all a resize reads: about 3 B per
  plain line before compression;
- an **attribute frame**:
  - an attribute table of interned `(fg, bg, flags, underline colour, link)`
    tuples, each a few varints;
  - a link table of interned `(id, uri)` pairs;
  - per line, attribute runs `(length, attribute id)`.

Layout flags are not stored as attributes: `WIDE_CHAR`, `WIDE_CHAR_SPACER`
and `LEADING_WIDE_CHAR_SPACER` come from the cell map, and `WRAPLINE` on the
last cell of every row but the last is implied by the line itself. A wide
character's spacer, when it is exactly what printing leaves (the wide cell's
attributes without `GRAPHEME`), is implied by the wide unit in both the cell
map and the attribute runs; anything else is stored as its own cell, so the
encoding stays total. All other flags (`DRAWN`, `GRAPHEME`, `PROTECTED`,
`PARTIAL_WRAPLINE`, `BLINK`, `OVERLINE`, every SGR bit) are kept, so decoding
a line at the width it was written gives back the same cells, including
kitty placeholder cells with their diacritics, image ids and placement ids.

Trailing cells equal to `Cell::default()` are dropped, as compact rows do
today. Blank cells with a background, attribute, link or marks are content
and stay.

A **segment** is at most 65,536 cells or 256 KiB of text. A longer logical
line is split into segments; each later segment is marked as a forced
continuation, keeps `WRAPLINE` for copy and search, and starts a new row when
rewrapped. Rewrap, decode and search work per segment is therefore bounded,
at the cost of one short row every 65,536 cells after a resize.

A block seals at 64 KiB of text, 4,096 lines, 256 KiB of attribute data or
4,096 distinct links, whichever comes first, and is compressed with LZ4
(`lz4_flex`). A frame that does not shrink is stored raw. The codec id is
per block, so a later change (for example zstd for blocks idle for minutes)
does not need a format version.

### 5.3 Coordinates

The grid keeps its signed `Line` space. History rows are the hot ring's rows
plus each cold line's physical rows at the current width. The index keeps a
prefix sum of rows per block, rebuilt on resize, so `Line` to (block, line,
row in line) is a binary search over blocks and a walk over one block's line
metadata (cached with the decoded block).

- `history_size` stays the exact number of physical rows at the current
  width.
- `history_origin` stays the monotonic count of physical rows removed, and
  document rows keep meaning `history_origin + history_size + line`.
- Eviction removes whole logical lines from the oldest block (the block
  keeps a first-live-line offset and is freed when empty). The history can
  therefore hold up to one logical line (at most one segment) fewer rows than
  the line limit, never more. `history_origin` advances by the evicted rows.
- `display_offset` and selections are unchanged: they are counted in rows.

### 5.4 Reflow

`Grid::resize_pulling_history` becomes:

1. Reflow the screen and the hot ring with today's code (bounded by the hot
   ring's size).
2. Recount every cold line's rows at the new width from the layout frames:
   `ceil(cells / width)` for lines with a trivial cell map, a walk of the
   cell-map runs otherwise. No text or attributes are read. Rebuild the
   block prefix sums. (Emoji sequences, whose clusters vary in scalar count,
   make many short runs; storing widths and scalar counts as two run
   streams would let the recount read widths only.)
3. Truncate to the line limit, reporting the exact number of evicted rows to
   `forget_oldest_rows` as today.
4. Clamp `display_offset`, rotate selections, and rebuild the view window if
   the viewport is in cold history.

`settle_rows` no longer touches history. `clear_partial_wraps` clears the
screen and hot ring and bumps a partial-wrap epoch; a cold block encoded
before the current epoch drops `PARTIAL_WRAPLINE` when decoded, so the O(history)
scan disappears.

A cold line is rewrapped **from the form it was written in**, in one step, by
the same rules today's reflow applies: wrap greedily, drop old leading
spacers, put a default leading spacer where a wide character would straddle
the edge, drop trailing default cells, and blank wide characters at one
column. When narrowing, the overflow of the line's last written row loses its
trailing blanks (`Row::shrink`); when widening, a last row left holding only
blanks is dropped (`is_clear`). With those two rules the prototype's rewrap
equals `Grid::resize` exactly (section 7.1).

One behaviour changes. Today each resize reflows the previous reflow's
result, so a narrow-then-wide sequence can lose a line's trailing typed
spaces (they lose `DRAWN`). Lazy rewrap always starts from the written form,
so a cold line comes back unchanged after any sequence of widths. Rows near
the screen keep today's behaviour.

### 5.5 Access paths

- **Rendering.** `scroll_display`, `scroll_to_point`, `vi_goto_point`,
  `resize_pulling_history` and output arriving while scrolled back all take
  `&mut Grid`; they decode the rows the viewport needs (plus the 13-row card
  band) into the view window before returning. `Index<Line>` serves those
  rows like hot ones, so `display_iter`, `RenderableContent`,
  `PaneSnapshot::capture_with_card_marks`, link and placeholder scanning,
  hints and accessibility text work unchanged. Decoding a block costs about
  10–30 µs for LZ4 and 0.5–1 µs per materialized row.
- **Fallback.** `Index<Line>` on any other cold row decodes into an
  append-only arena owned by the grid, cleared on the next `&mut` access, so
  references stay valid. It exists for callers not yet converted; debug
  builds count it, and tests fail if a deep reader uses it.
- **Deep readers** use two primitives:
  - `row_end(line) -> RowEnd { wraps, leading_spacer }`, answered from the
    index and cached metadata, for every walk that only follows `WRAPLINE`
    (search chunk bounds, `soft_wraps`, Lines selection, restore boundaries,
    vi motions);
  - `visit_rows(lines, f)`, which decodes rows at the current width one at a
    time into scratch storage, for copy, the control API, session snapshots,
    accessibility output, `rest_of_row` and Semantic expansion.
- **Search.** Cold blocks are immutable, so a search clones their `Arc`s
  under the terminal lock and scans their text frames on a worker without it.
  The regex runs over each line's text (segments joined, within the existing
  64 KiB and 256-row haystack limits); a match maps back to cells through the
  line's cell map only when it is found. The hot ring and screen keep today's
  path. The layout token already invalidates work when a resize changes row
  numbering.
- **Selection.** `Selection::to_range` caches its resolved range per
  selection and grid revision, so Semantic and Lines expansion run once, not
  every frame.
- **Copy and Select All.** `visit_rows` streams decoded rows into the
  existing `selection_to_string` logic; a fast path copies cold text frames
  directly when a selection covers whole cold lines.
- **Links and hints.** Viewport only, through the view window. Decoded
  blocks intern each link once, so cells of one link share an `Arc` and the
  pointer fast path keeps working; a link that continues across a block
  boundary is compared by string up to 4,096 bytes, as today.
- **Session snapshots.** `restore::snapshot_from` reads the newest rows
  through `visit_rows` at the current width and writes the same version 1
  format. Loading is unchanged: `replay` goes through the parser. No format
  change is needed.

### 5.6 Memory accounting

`scrollback-bytes` becomes a budget of resident bytes, counted
incrementally:

- hot rows: `40 + capacity × 24` each, plus each `CellExtra` (56 B plus
  marks) and link strings, counted when a row enters the ring;
- cold blocks: both frames' allocated bytes plus the index entry;
- the open block, the view window and the block cache (each bounded).

When the total exceeds the budget, the oldest cold lines are evicted. The
line limit (`scrollback`, 10,000 by default) still applies on top, so
default panes hold far less: 10,000 plain lines take about 0.6 MB in the
hot ring plus about 0.1–0.5 MB of blocks, against 25 MB today. The
`effective_scrollback_lines` conversion and its per-resize recomputation go
away, which also brings OSC 8 URIs inside the budget. Settings and
`docs/CONFIG.md` describe the budget as measured bytes.

Nothing allocates per history line: lines live in blocks of tens of KiB, so
the heap does not fragment and a resize allocates nothing proportional to
history (today's 4.2 GB after-resize peak disappears).

### 5.7 Disk spill: no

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

### 5.8 Untrusted input

Every bound holds when the output is hostile:

| Input | Bound |
|---|---|
| Combining-mark floods | 30 marks per cell (existing), so at most 31 scalars per cell |
| One endless line | 65,536 cells or 256 KiB of text per segment; rewrap, decode and search are per segment |
| Attribute churn (a new colour every cell) | the block seals at 256 KiB of attribute data; measured 1,444 B per line, below today's 2,464 |
| Unique OSC 8 links | the block seals at 4,096 links; URI bytes count in the budget; per-URI length is the parser's existing cap |
| Incompressible text | stored raw, never larger than raw plus the frame header |
| History size | the byte budget and the line limit, enforced on every seal and eviction |
| Decoder input | only blocks Kettle wrote, in memory; the decoder still checks every varint, length, table index and UTF-8 boundary against the frame and fails closed (blank line plus a debug assertion) |
| Lock hold | encoding a line happens when it leaves the hot ring; sealing compresses at most 64 KiB; decoding for the viewport decodes at most two blocks per frame |
| Search | per-slice text, cell and haystack limits as today; cold scanning runs off the lock |

The encoder and decoder have no `unsafe` code and use `lz4_flex`'s safe
encoder and decoder.

### 5.9 Crate boundaries and API

The store belongs in the vendored `alacritty_terminal`, at the `Storage`
layer.

- One coordinate space: `display_offset`, selection, vi mode, the graphics
  and row journals, `history_origin`, `RenderableContent` and the eviction
  accounting already live there, and they must agree on what a row is.
- Lazy reflow is a change to `grid/resize.rs`, which owns reflow.
- Building the store in `kettle-core` over an unchanged alacritty grid would
  split the `Line` space at alacritty's ring: scrolling, selection, vi mode
  and rendering would stop there, and every count-only caller would need a
  second coordinate system.

Shape of the patch:

- a new `grid/cold/` module (encoding, blocks, index, rewrap, cache) with no
  dependency on the rest of the grid beyond `Cell`, `Row` and `Flags`;
- a `HistoryStore` trait on `Storage`, implemented by the cold store for
  `Grid<Cell>` and by a no-op store for the `Grid<char>`/`Grid<usize>` test
  grids, so the generic grid and its tests keep working;
- the `row_end` and `visit_rows` primitives on `Grid`, first implemented over
  today's ring (milestone M1), then over the cold store;
- `vendor/README.md` records every change, as for the existing patches.

`kettle-core` changes its deep readers and the budget; `kettle-ui` changes the
control-API preflights; `kettle-render` needs nothing if the view window
covers the 13-row card band.

### 5.10 Dependencies

`lz4_flex` 0.11 (MIT, pure Rust, `safe-encode` and `safe-decode`). The
prototype also measured `zstd` 0.13 (BSD-3-Clause; `zstd-sys` is
BSD-3-Clause AND BSD-2-Clause and builds C). Both pass `deny.toml`'s licence
and source checks. zstd level 1 stores 17–46% less than LZ4 on text that is
not highly repetitive, but decompresses 1.5–8× slower and needs a C toolchain
on every target, so it is not the default.

## 6. Complexity targets

`L` is the number of history lines, `B` the number of blocks (about
`L / 650` for 100-character lines), `S` the screen plus hot ring, `T` the
history's text bytes.

| Workload | Today | Target |
|---|---|---|
| W1 memory | `O(L × cols)`: 2,480 B per line | `O(T / ratio)`: ≤ 10 B per benchmark line, ≤ 50 B per typical line, never above today's per line |
| W1 print | `O(L)`, 1.40 s at 1M lines | `O(L)`, no slower than today; encoding replaces row compaction on the same path |
| D1 defaults (10,000 lines) | 64 MB budget, about 25 MB of history | under 2 MB of history |
| W2 search for the oldest line | `O(L)` cell materialization, one 1,000-line slice per frame: 8.7 s at 1M | `O(T)` over decompressed text, off the lock: well under 1 s at 1M lines with the time-budgeted search scheduler |
| W3 reflow | `O(L × cols)` eager, 1.2–2.8 s at 1M, 4.2 GB resident after | `O(S × cols + L)`: layout recount only (5.6 ms at 1M), no transient memory |
| W4 long lines (80 B – 1 MB) | `O(bytes)` | `O(bytes)`; per-segment bounds |
| W5 CJK, emoji, sequences, marks | `O(cells)` | `O(cells)`; 81–147 B per line stored for CJK and emoji (LZ4) |
| W6 many tabs | per-pane screen and history | the cold store is allocated only once history exceeds the hot ring |
| W7 paste | unaffected | unaffected |
| W8 images | placements anchored to document rows | unchanged; document rows stay exact |
| Scrolling into cold history | `O(rows)` | `O(rows)` plus at most two block decodes per frame |
| Copy all history | `O(L × cols)` cells | `O(T)` decoded text |

## 7. Prototype

The prototype is a scratch crate outside the workspace that links the
vendored `alacritty_terminal` and feeds each corpus through a real `Term`
(120 × 40, mode 2027 on, as Kettle runs). It streams history the way the
proposal would: after each 64 KiB read, rows older than 1,024 history rows
are moved, whole logical lines at a time, into 64 KiB blocks. Everything
runs on one core of an i9-10900K (Ubuntu 26.04) with the load under 2.

Corpora (deterministic):

| Corpus | Content |
|---|---|
| `c31` | the benchmark's 100-character filler |
| `log100` | synthetic log lines: time, level, module, words, hex ids |
| `random100` | random printable ASCII (incompressible) |
| `source` | `cat` of the vendored grid's Rust sources (34 characters on average) |
| `ls_color` | `ls --color`: 5–8 names per line, each in its own SGR colour |
| `compiler` | rustc-style coloured diagnostics with gutters and carets |
| `truecolor` | bat-like 24-bit syntax highlighting, one colour per token |
| `cjk` | 40 random CJK ideographs per line |
| `emoji` | 40 random emoji per line |
| `emojiseq` | 40 ZWJ, flag, skin-tone and VS16 emoji clusters per line |
| `combining` | 80 letters, each with U+0301 (periodic, so it compresses extremely) |
| `links_ls` | `ls --hyperlink`: 5–8 unique `file://` OSC 8 links per line |
| `links_repeat` | diagnostics carrying 1–2 OSC 8 links from a set of 20 URLs |
| `hostile_sgr` | a new 24-bit foreground and background on every cell |
| `hostile_links` | a new unique 200-byte OSC 8 URI on every fourth cell |

### 7.1 Correctness

- **Round trip.** Every line of every corpus, encoded and decoded at the
  width it was written, equals the grid's own rows cell for cell (character,
  marks, colours, all flags, underline colour, link id and URI): 0
  mismatches.
- **Rewrap.** For each corpus at 20,000 lines and four width changes
  (120→49, 49→120, 120→37, 37→83), each line decoded from its written form
  and rewrapped once was compared with the grid's own `Term::resize` result:
  1,181,556 lines, **0 differences** with the two trailing-blank rules of
  section 5.4. Without them, 47,525 lines differ, all in trailing typed
  spaces.
- **Row counts.** The row count from the layout frame alone equals the
  rewrapped row count for every line.

### 7.2 Size

Bytes per history line at 120 columns, 100,000 lines per corpus, 64 KiB
blocks, three frames per block. "Today" is the grid's structural cost: the
`Row`, its cell buffer, each `CellExtra` and link strings, before allocator
rounding.

| Corpus | Today | Raw (no compression) | LZ4 | zstd-1 |
|---|---|---|---|---|
| c31 | 2,464 | 104.2 | **7.0** | 2.7 |
| log100 | 2,464 | 104.2 | **46.6** | 31.6 |
| random100 | 2,464 | 104.2 | **101.6** | 84.3 |
| source | 1,005 | 37.4 | **13.1** | 9.1 |
| ls_color | 2,373 | 113.3 | **91.1** | 57.0 |
| compiler | 968 | 40.2 | **10.8** | 6.9 |
| truecolor | 1,256 | 65.1 | **26.1** | 16.2 |
| cjk | 1,984 | 127.2 | **121.8** | 88.1 |
| emoji | 1,984 | 167.3 | **80.5** | 53.7 |
| emojiseq | 4,544 | 499.0 | **147.1** | 79.2 |
| combining | 6,784 | 247.5 | **2.9** | 1.5 |
| links_ls | 3,746 | 760.7 | **263.1** | 174.8 |
| links_repeat | 997 | 53.7 | **12.8** | 8.2 |
| hostile_sgr | 2,464 | 1,778.7 | **1,443.7** | 1,032.7 |
| hostile_links | 11,339 | 6,378.8 | **5,394.3** | 3,172.0 |

- The benchmark filler at 10k, 100k and 1M lines: 7.0 B per line with LZ4
  at every size (7.0 MB at 1M lines), 2.7 B with zstd-1. With 16 KiB blocks,
  9.0 B (LZ4); with 256 KiB blocks, 6.5 B.
- Random printable text reaches its entropy (about 82 B per 100 characters)
  with zstd and stays raw with LZ4: the codec cannot beat the content.
- Unique links are dominated by their URIs, stored once per block. Attribute
  churn is the one case where the encoding saves little, and it is still
  below today.

### 7.3 Speed

Single core, i9-10900K. Throughputs are per byte of stored text. Encode,
decompress and scan come from a run with the load under 1.5; rebuild and
recount from the final three-frame run, during which the host's load reached
5, so treat small differences as noise.

| Corpus | Codec | Encode MB/s | Text decompress GB/s | Decompress + scan GB/s |
|---|---|---|---|---|
| c31 | LZ4 | 139 | 13.3 | 9.9 |
| c31 | zstd-1 | 132 | 8.6 | 6.9 |
| log100 | LZ4 | 115 | 3.3 | 3.0 |
| log100 | zstd-1 | 105 | 1.5 | 1.4 |
| truecolor | LZ4 | 42 | 2.9 | 2.7 |
| cjk | LZ4 | 106 | 16.6 | 11.8 |
| emoji | LZ4 | 114 | 3.0 | 2.8 |

| Corpus (LZ4) | Resize recount per 100k lines | Rows rebuilt per second |
|---|---|---|
| c31 | 0.6 ms (5.6 ms at 1M lines) | 1.23 M (at 1M lines) |
| truecolor | 0.6 ms | 0.92 M |
| cjk | 1.3 ms | 0.75 M |
| emojiseq | 12.6 ms | 0.16 M |
| links_ls | 0.6 ms | 0.28 M |
| hostile_sgr | 0.6 ms | 0.33 M |

- **Search.** Decompressing and scanning all cold text of 1M benchmark lines
  (101 MB) takes 10 ms with LZ4; the regex engine, not storage, sets the pace.
- **Resize.** Recounting 1M benchmark lines at a new width reads only the
  layout frames: 5.6 ms. Keeping layout apart from attributes matters: with
  one shared metadata frame, the recount for `hostile_sgr` took 120 ms per
  100k lines instead of 0.6, because it had to decompress the attribute
  table. Emoji sequences stay slower (12.6 ms per 100k) because clusters with
  different scalar counts break the cell map into many runs (section 5.4).
- **Encoding.** The prototype encodes about 1.3M plain lines per second
  (0.75 µs per 100-character line), with LZ4 adding little. It reads cells
  through `Row`'s public iterator. A loop over a row's stored cells as a
  slice, which code inside the grid can use, took 0.2–0.4 µs per line on a
  busy laptop, and is bound by reading the 2.4 KB of cells. For comparison,
  the parser takes 0.3–0.5 µs per line in the same harness, and today's path
  already copies every scrolled row once to compact it. Section 8 covers the
  risk.
- **Rebuilding rows** for display, including allocating each `Row`, runs at
  about 1.2 M rows per second for plain text: a 40-row viewport costs about
  35 µs.

The prototype is not tuned: it keeps per-line scratch vectors, walks cells
through bounds-checked indexing, and validates UTF-8 per line.

## 8. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Row counts or identity drift from what eager reflow gives | misplaced prompt marks, images, search hits, selections | differential tests against the legacy grid on every count; single-step rewrap proven equal on 1.18M lines; keep the legacy path behind a test switch |
| Print path slows down | the print benchmark regresses | encode from slices inside the grid; budget ≤ 0.3 µs per plain line; if measured slower than today by more than 5%, move encoding to a worker (M7) |
| Per-frame work on cold rows | frame time grows when scrolled back | view window filled in `&mut` paths; `to_range` cache; fallback arena counted in tests |
| Lock hold time | stalls while sealing or decoding | 64 KiB blocks; search off the lock; at most two block decodes per frame |
| Behaviour change: trailing typed spaces survive narrowing | copy of a resized wrapped line keeps spaces it used to drop | documented; matches Kettle's typed-space copy policy |
| Budget semantics change | a pane keeps more lines for the same `scrollback-bytes` | Settings label and `CONFIG.md`; line limit unchanged |
| Large patch on a vendored crate | upgrade cost | self-contained `grid/cold/` module behind a trait; documented in `vendor/README.md` |
| Links over 4,096 bytes across a block boundary | split into two links for pointer-only comparison | rare; blocks end at line boundaries |
| Session snapshot reads cold rows | save takes longer | ≤ 10,000 rows; decode cost about 10 ms |
| Restore sidecar versioning | the row tuple grew from 3 to 4 fields on 2026-11-27 without a version bump | no format change here; bump to version 2 separately |
| Hostile content compresses badly | memory per line near raw | bounded by the budget; never above today per line |

## 9. Tests

- **Codec property tests** in `grid/cold/`: arbitrary rows (random characters,
  marks up to 30, every flag, colours of each kind, underline colours, links,
  wide characters with and without spacers, leading spacers, one-column
  widths) round-trip at the written width; rewrap at random widths equals
  `Grid::resize` on a grid holding only that line; `rows_at_width` equals the
  rewrapped row count.
- **Differential grid tests.** Extend `grid/compact_tests.rs`, which already
  runs random output, controls and resizes against a full-width grid, to run
  a cold-store grid with a 4-row hot ring and 256-byte blocks against the
  legacy grid, comparing every row, `history_size`, `history_origin`,
  `display_offset`, selection text, search results and session snapshots
  after every step. Single resizes compare exactly; sequences of resizes
  compare modulo trailing blank cells.
- **Fuzzing.** A `cold_codec` target for round-trips of arbitrary row
  sequences (with `arbitrary`), a `cold_decode` target that feeds arbitrary
  bytes to the decoder and must neither panic nor allocate beyond the frame
  size, and the existing `term` target with the cold store on and tiny
  thresholds.
- **Session restore.** A golden test that `snapshot_from` produces
  byte-identical version 1 sidecars for the same content with and without the
  cold store, and the existing load tests for saved sidecars.
- **Scaling tests** (ignored by default, run in the performance lane): 10k,
  100k and 1M lines; growth exponent under 1.1 for print, memory and search,
  bytes-per-line ceilings per corpus, and resize time independent of history
  size.
- **Representation-specific tests** that pin `Row::capacity` or
  `size_of::<Cell>()` accounting (listed in section 4.3's inventory) are
  rewritten against the new accounting.

## 10. Milestones

Effort is in focused engineering days. Each milestone lands on its own with
tests and a passing gate.

| # | Milestone | Effort | Depends on | Files |
|---|---|---|---|---|
| M1 | `row_end`, `visit_rows` and a cached `to_range` over today's ring; convert every deep reader in the vendored engine | 2–3 | — | vendored `grid/mod.rs`, `selection.rs`, `term/search.rs`, `vi_mode.rs`, `term/mod.rs` copy functions |
| M2 | Convert `kettle-core` and `kettle-ui` deep readers to the primitives | 2–3 | M1's API (can start from a stub) | `kettle-core` `search.rs`, `grid_text.rs`, `restore.rs`, `hints.rs`, `term.rs` text helpers, `command_marks.rs`; `kettle-ui` `app/ctl.rs` |
| M3 | Cold codec module with property tests and fuzz targets, not yet wired in | 3–4 | — | new vendored `grid/cold/*`, `fuzz/` |
| M4 | Measured-bytes accounting over today's ring, OSC 8 URIs counted, Settings and docs | 1–2 | — | `kettle-core` `term.rs` budget, `kettle-config`, `docs/CONFIG.md` |
| M5 | Hot ring plus cold store in `Storage`: migration, eviction, origin, view window, fallback arena, clears, alternate screen, partial-wrap epoch; behind a switch | 5–8 | M1, M3 | vendored `grid/storage.rs`, `grid/mod.rs`, `grid/row.rs`, `term/mod.rs` |
| M6 | Lazy reflow: hot eager, cold recount, prefix sums, truncation counts, differential resize tests | 3–4 | M5 | vendored `grid/resize.rs`, `term/horizontal.rs` |
| M7 | Cold fast paths: off-lock text search; streamed copy; snapshot from cold; encoder worker if the print path regressed | 3–5 | M5 (search needs M2) | `kettle-core` `search.rs`, `kettle-ui` `app/search.rs`, `term.rs` copy |
| M8 | Hardening and docs: fuzz campaigns, scaling tests, switch removal, `ARCHITECTURE.md`, `PERFORMANCE.md`, `vendor/README.md`, full benchmark run | 3 | M6, M7 | docs, tests |

Total about 22–32 days of work.

**Parallel lanes**, with little file overlap:

- **Wave 1, four agents at once:** M1 (vendored readers), M2 (Kettle
  readers, against M1's signatures agreed up front), M3 (new `grid/cold/`
  files only), M4 (budget code and docs). M1 and M3 share only
  `grid/mod.rs`'s module list; M2 and M4 share `kettle-core/src/term.rs`, but
  different functions.
- **Wave 2, one agent:** M5 then M6. Both rewrite `storage.rs`, `mod.rs` and
  `resize.rs`; splitting them would conflict constantly.
- **Wave 3, two or three agents:** M7's search lane (`kettle-core` and
  `kettle-ui` search), M7's copy and snapshot lane, and M8's fuzzing and
  scaling tests.

Wall-clock with that split: about 12–16 working days.

## 11. Expected position

Against the six-terminal Linux field measured at 1M lines (section 2), the
design moves Kettle from last to:

| Workload | Kettle today | Kettle projected | Field |
|---|---|---|---|
| W1 memory, 1M lines | 2,404 MiB (last) | about 43–50 MiB: process base about 35–40 MiB, hot ring under 1 MiB, cold history about 7 MB | GNOME Terminal 42, Terminator 64, Ptyxis 174, Ghostty 216, Konsole 1,686: **second** |
| W1 memory, 10k lines | 64.5 MiB | about 36–40 MiB | GNOME Terminal 23, Terminator 45: **second** |
| W2 search, 1M lines | 8.7 s (the only one that found it) | well under 1 s | others not shown within 60 s: **first** |
| W3 reflow, 1M lines | 1.21 / 2.63 s (last) | tens of ms, dominated by the frame | Ptyxis 82 / 73 ms, GNOME Terminal 162 / 116 ms: **first** |
| W1 print, 1M lines | 1.40 s | 1.2–1.4 s if encoding stays within budget | Ghostty 0.77, VTE 1.17–1.23, Konsole 3.17: **middle** |
| W5, W6 frames, W7 | unchanged | unchanged | not addressed here |

These are projections from prototype numbers and today's measured base
memory; only a full benchmark run on the finished change can confirm them.
Compact history removes three of the largest gaps (memory per line, resize
time and the resize memory peak) and, with the time-budgeted search
scheduler, a fourth (search time). It does not address the 4 MiB paste limit,
redraw cadence under full-screen updates, or the per-character cost of wide
text. Disk spill would not change the standing: the benchmark counts tmpfs
history as memory, and the gap to VTE comes from compression, which this
design matches.
