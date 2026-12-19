# Terminal core

Part of the [Architecture overview](../ARCHITECTURE.md). How PTY output
becomes terminal state: the per-pane data flow, scrollback storage, the PTY
lifecycle, synchronized output, VT behaviour, search, colours and transcript
stripping.

## Per-pane data flow

```mermaid
sequenceDiagram
    accTitle: Per-pane data flow
    accDescr: Shell output goes through the pump and parser into the extractor and terminal grid, the UI draws it, and input returns through a bounded input worker.
    participant Shell
    participant PTY as portable-pty
    participant Pump as blocking pump
    participant Reader as parser thread
    participant Ext as kettle-vt Extractor
    participant VT as vte + alacritty Term
    participant Side as images/prompts/cwd
    participant Input as bounded two-lane input worker
    participant Proxy as EventProxy
    participant UI as winit loop
    participant GPU as wgpu/glyphon

    Shell->>PTY: stdout bytes
    PTY->>Pump: read()
    Pump->>Reader: bounded recycled buffer
    Reader->>Ext: feed(bytes)
    Ext-->>Side: Image/DeleteImages/VirtualImage/Animation/<br/>RelativePlacement/Prompt(OSC133)/Cwd(OSC7)
    Ext->>VT: Pass(bytes) → Processor::advance(&mut Term)
    VT->>Input: DSR/DA/OSC replies (priority lane)
    VT->>Proxy: Title/Bell/Clipboard/ColorRequest/Wakeup
    Proxy->>UI: EventLoopProxy.send_event(Wakeup)
    UI->>UI: request_redraw() (coalesced)
    UI->>GPU: render_frame(panes, images+placeholder/relative tiles, tabbar, overlay)
    GPU->>UI: present
    UI->>Input: key / mouse / paste / focus bytes (user lane)
    Input->>PTY: bounded nonblocking chunks
```

The blocking PTY `read()` runs on a small pump thread, so the parser thread can
still wake at a DEC 2026 synchronized-update deadline while no bytes arrive.
Their handoff is a four-slot channel of recycled 64 KiB buffers, so an output
flood applies backpressure instead of growing a queue. If the pump thread
cannot start, the pane closes through its normal exit event rather than
leaving the parser waiting on a channel with no sender. The parser force-ends
an unterminated synchronized update at its deadline before returning any
chunk that is ready at the same time, so a sustained queue cannot starve the
flush, and EOF flushes at once. It then bumps the output generation and wakes
the UI after releasing the terminal lock. [Threading model](threading.md)
covers the threads and their teardown.

### Output generation and grid reads

`Terminal::output_generation` is a cache-invalidation and paint-scheduling
counter, not an exact grid revision. Parsing can commit several grid chunks
before `publish_output_if_ready` increments it once and requests a wake, so a
reader between commit and publication can see new cells under the old
counter. The required order is **grid commit, generation increment, then gated
wake**, and every reader must tolerate that gap:

- **A frame samples once and rechecks.** `App::redraw` samples every pane's
  generation before any pane maintenance or grid capture, and commits those
  samples only for `FrameOutcome::Presented`. Fresh snapshots keep that
  cutoff; reused snapshots keep their original one. After presenting, a
  second check defers another paint if publication raced a reader. Sampling a
  live generation after a cache check or capture could mark older state
  current and lose an invalidation, for example leaving stale link or search
  highlights on screen with no redraw to clear them.
- **Context-menu snapshot reuse** (`pane_snapshots_match_current_layout`,
  `stage_output_generations_for_frame`) stages the cached generations, never a
  live counter, so racing output stays pending.
- **Search, links and accessibility** sample the key before reading the grid.
  An unchanged key can briefly keep old results, and the frame retry picks up
  the publication. Regex continuations also compare the materialized text and
  bounds, so an in-place rewrite under the same key cannot resume offsets into
  old text.
- **Recording, session logs, the control API and damage tracking** do not use
  the counter: the first two consume ordered raw byte queues, the control API
  copies cells under the grid mutex and pages by a content-derived snapshot id,
  and damage tracking compares copied cells.
- **Output triggers** drain a separate bounded copy of the row mutation
  journal under the grid lock, so consumed matches move with their rows. If
  that journal overflows, consumed text stays suppressed until a reset or
  cache eviction, because lost movements cannot prove a new occurrence.

Unlike that counter, the engine's `Grid::revision` is exact: every mutable
access to a row or cell, scroll, resize, reset and history change moves it
under the grid mutex. A double-click (semantic) selection keeps its resolved
range with the revision, so `Selection::to_range`, which every frame calls,
walks the grid only after a change, and each walk is capped at
`MAX_SEMANTIC_EXPANSION_CELLS`.

### Scrollback row storage

The vendored `alacritty_terminal` grid keeps history in three tiers behind
`Storage` (see the [compact scrollback design](../design/scrollback-compaction.md)
and [Performance](../PERFORMANCE.md)):

1. **Screen.** Visible rows store a full-width `Row<Cell>` and are never
   compact, so code that slices a row (`row[..]`) is restricted to the screen;
   debug builds assert it.
2. **Compact hot ring.** The newest `hot_rows_for(lines)` history rows stay in
   the ring buffer as compact rows: a row moving into history drops its
   trailing run of default cells, keeping one to stand for the run. The
   full-width buffer goes back to the cleared bottom row, and spare
   allocations are recycled (`GridCell::take_cells`, `Row::recycle`).
3. **Cold store (`grid/cold/`).** Older rows are encoded on the parser thread
   as logical lines into immutable blocks of LZ4-compressed text, layout and
   attribute frames, plus a link table sharing the cells' `Hyperlink`
   allocations. The decoder validates every length, index and UTF-8 boundary
   and fails closed, with no `unsafe` code. Line positions and counts are
   64-bit, so `history_size`, `history_origin` and `display_offset` stay exact
   across eviction and resize. Eviction drops whole blocks or trims the oldest
   line, and promotion back into the ring moves only a bounded suffix of rows.

**Column-change reflow is lazy.** A width change recounts each regular cold
line from its layout frame alone (`grid/cold/rewrap.rs`), decoding no cells.
Lines that differ from their natural layout keep a small per-block side
entry; irregular lines fall back to the grid's own reflow (`reference.rs`).

**Readers must not index cold rows.** Per-frame viewport readers
(`display_iter`, the inline-card band, placeholder scanning) index
`grid[line]` directly, which works because every path that moves the view
fills a view window of owned rows for the viewport plus a margin. Anything that
walks history must go through `Grid::with_row`, `visit_rows`,
`visit_rows_rev`, `visit_cells_after`, `visit_cells_before`, `row_end`,
`row_ends`, `row_occupied` or `row_is_clear`, which decode one block at a time
into a reused scratch row. Direct `Index<Line>` access to a cold row outside
the view window falls back to a small bounded arena, counted by
`Grid::cold_fallback_reads` and debug-asserted against overflow. Read caches
(a decoded-block LRU and a parsed-layout cache) are allocated only on the first
cold read, so an idle pane's store stays tiny.

`scrollback-bytes` still derives the history line cap from the full-width row
estimate, so compression changes memory, not how many lines are kept
([CONFIG.md](../CONFIG.md) covers the per-cell and OSC 8 bounds).

OSC 8 links live outside cells as shared `Hyperlink` allocations. A URI over
`MAX_HYPERLINK_URI_BYTES`, or a link over budget, is refused with the shared
`Hyperlink::refused` sentinel rather than truncated; an over-long `id` is
replaced with a generated one. Each pane's `HyperlinkBudget` charges every kept
link against `scrollback-bytes`, and cold blocks return the charge as soon as
the last cell holding a link leaves history.

### Output paint pacing

Output paints at most once per frame budget derived from the monitor's
refresh rate (`output_frame_budget_for_refresh`). Under a sustained flood the
budget stretches (`effective_output_budget`), so fewer snapshots take the
`Term` lock the parser needs. A paint counts toward the flood only while some
pane's parser is behind its output (`PtyReadProgress::pending_chunks`), so a
program redrawing the whole screen at 60 Hz still paints at the monitor's
rate.

### Typed echo

Output within `TYPING_ECHO_WINDOW` of a keystroke skips the output coalescer
and requests a redraw at once. On macOS `request_redraw` is not paced to the
display, so a shell that answers one key with two writes gets two frames, and
the first stays on screen for a whole refresh. zsh-autosuggestions does this
on each key that changes the suggestion: one write erases the old
suggestion, the next draws the new one about a millisecond later.

`crate::typed_echo` handles this per keystroke:

- **Stamping.** Each output publication is stamped in the pane's
  `OutputWakeGate` (`Terminal::output_published_at`) before the `Release`
  increment of the generation, so a reader that acquires a generation sees
  that publication's time or later. `ui_geometry.typed_echo` reports counts.
- **Learning.** `note_keystroke` records the panes a key reached, keeping only
  those that took typed text (a printable character or backspace,
  `typed_echo::is_typed_text`) and whose output was fully painted. Pastes,
  Enter, Tab, arrows and control keys never count, because Enter's newline,
  command and prompt arrive in separate writes in any shell and would teach
  every shell to wait. On macOS a pane whose typed echo split within
  `ECHO_SETTLE` is remembered for `SPLIT_MEMORY`.
- **Settling.** A later typed echo in such a pane is held at its first wake
  and paints when the second write's wake arrives or at `ECHO_SETTLE`,
  whichever is first. Arming the settle reopens the pane's output latch
  (`plan_typed_echo_paint`), acknowledging first and reading the generation
  after, so the second write either shows in that read or raises a fresh wake.
  The latch gates wakes, not output, so reopening it early can add a wake but
  never lose one. `about_to_wait` waits once, for the deadline; nothing polls.
- **The settle phase** (`Idle`, `Armed { deadline, key }`, `Queued`) never
  extends its deadline, cancels rather than wakes for a hidden window or
  pending recovery, and leaves `Queued` when the next redraw begins, so a
  failed redraw is not retried every turn. Output after a key that would not
  settle on its own paints at once.

Counting publications cannot tell whose they are: a key sent before the
previous echo published shares its baseline (`key_sent` then marks it
uncertain and only the deadline releases it), and a split read or an async
prompt redraw can release a settle early, in which case the echo paints as it
would without the settle. A single-write echo in a learned pane always waits
the full `ECHO_SETTLE`, which stays below the minimum output budget. Windows,
X11 and Wayland keep the immediate path.

### Input worker

Pane-bound bytes never block the App thread. Each pane's input worker is
separate from its output pump and parser and has two bounded lanes: user input
(keys, mouse, focus, paste, Lua, remote commands and control requests) and
higher-priority protocol replies. The worker writes a message in small chunks
and takes the next only when the current one is complete, so a reply never
lands inside a paste, and it alternates lanes so neither starves. Enqueueing
returns `PaneInputResult::{Queued, ReadOnly, Backpressured, Oversize, Failed}`;
a failed worker is sticky and closes the pane, and control requests report the
same distinctions as errors. A terminal paste over `paste-max-bytes` is
refused before wrapping or fan-out, never shortened.

User input, pastes and protocol replies have separate budgets
(`MAX_USER_INPUT_MESSAGE_BYTES`, `MAX_QUEUED_USER_INPUT_BYTES`,
`MAX_QUEUED_PASTE_EXCESS_BYTES` in `mux.rs`), so a full-size paste cannot
starve typing, and the app-wide queue behind an in-flight clipboard image
reserves its own allowance for keys. Protocol replies (DSR, DA, OSC queries)
use a priority lane with its own depth and byte budget. A reply that would
exceed it is dropped and logged once per run of drops, so a program that stops
reading cannot cost the session; a single reply larger than the whole budget
fails the worker and closes the pane. Broadcast fan-out returns the strongest
result across its targets and builds at most one raw and one bracketed paste
payload whatever the pane count.

Terminal events reach the App through one bounded queue per pane that holds
only replies to the program's queries. State events (bell, title, cursor
blinking, exit) are latched in `LatchedEvents`, newest kept, and a reply that
finds the queue full is dropped. OSC 52 stores and loads use a bounded ordered
journal (`take_clipboard_events`) in which every load is a read barrier, even
across targets that may alias; evicting an old store also drops the reads that
depend on it, so they never observe unrelated clipboard contents. Reply loss is
sticky, so headless `kettle exec` cannot report successful delivery after a
query was lost. Nothing a program prints can close its pane.

## PTY lifecycle

Terminal construction starts the reader and waits for the pump before
spawning the child. A thread can still be descheduled between announcing
readiness and entering `read`, so on Unix the pump also keeps Kettle's
parent-side slave descriptor:

- On macOS it keeps it until the direct child has exited and the master is
  empty, because the last close of a slave there can discard unread output.
  While it is held, a child whose output is stopped (Ctrl+S) waits in its exit
  until output resumes, so closing a pane and `kettle exec` restart output
  with `tcflow(TCOON)` before closing the descriptor.
- Linux keeps unread output across the last close, so the pump releases the
  descriptor at its first read.

The spawned child marks every inherited descriptor above stderr close-on-exec
before `exec`. macOS asks the kernel which descriptors are open instead of
trying every number up to the soft limit, so a launcher's huge descriptor limit
cannot slow pane startup.

Completion is event-driven: Linux polls the master and a pidfd together,
macOS uses one kqueue for master readability and `NOTE_EXIT`, and other Unix
targets fall back to bounded polling with non-reaping `waitid(WNOWAIT)`. The
reader publishes `Reading`, `Eof`, sticky `Failed` or `EofTimeout` before its
sender drops, so a disconnect cannot relabel a read error as success. Unix
requires an orderly EOF, with a bounded wait, so a `setsid()` descendant
holding the slave cannot park exit policy forever. ConPTY may hold its output
handle after the final repaint, so after a quiet interval, and only once a Job
Object query shows no descendant can still write, Kettle starts an
asynchronous pseudoconsole close while the reader stays live.

In the GUI, only the reader's ordered `Exit` event may drop a pane, after all
earlier bytes have been parsed. A direct `try_wait` in `Mux::reap` would take
the status too early, and the upstream `ChildExit` notification can arrive
before the final drain; neither is a lifecycle boundary. A held pane whose
status was not ready is polled once a second until collected.

The raw-output tap has an explicit delivery policy: Lua output hooks use a
bounded best-effort sender that may drop under plugin backpressure, while
recordings and `kettle exec` are lossless, with a small queue that blocks the
PTY reader before it takes the terminal lock. `kettle exec`'s exit codes,
process-scope teardown, stdin forwarding and VEOF handling are described in
[Automation and MCP](../AGENT.md) and the
[Agent control plane](control-plane.md).

Recordings and session logs share one bounded persistence transport with
nonblocking admission. A full queue closes that capture explicitly, drains
what was accepted and reports the overload (the GUI shows
`[REC INCOMPLETE]`), because a marker written into a full queue could not be
guaranteed. In the GUI, the worker owns opening, flushing and destroying the
files, so no event loop or parser does filesystem I/O. `kettle exec --record`
instead opens the file and flushes its header synchronously at startup before
creating the PTY so it fails closed on setup errors (see
[Session recording](../RECORDING.md)). A short write is
truncated back to the last complete record, keeping a valid NDJSON prefix.
GUI development recording subscribes to the same output fan-out as redraw and
close drains, so it cannot steal output from Lua or skip a pane's final bytes.

### Synchronized output

A DEC 2026 synchronized update (BSU `CSI ? 2026 h` … ESU `CSI ? 2026 l`)
pauses only what reaches the screen. The vendored `vte` parses the update as
it arrives, so text, graphics, OSC 133 marks, titles and notifications apply
in wire order, and every query inside it (DECRQM, DSR, DA1, kitty `a=q`) is
answered at once from the state at its place in the stream. DECRQM 2026
answers `1` while an update is open. Ghostty, foot, Contour and kitty 0.33+
behave the same way.

```mermaid
sequenceDiagram
    accTitle: Synchronized output hold
    accDescr: During a synchronized update the reader answers queries at once but holds the frame, so the UI draws the last snapshot until the update ends.
    participant App
    participant Reader as reader (vte + Term)
    participant Hold as SyncHold
    participant UI as redraw
    App->>Reader: BSU, text, CSI 6 n
    Reader-->>App: cursor position report, at once
    Reader->>Hold: held (under the Term lock)
    UI->>Hold: held? (under the Term lock)
    Note over UI: draws the pane's last snapshot, images included
    App->>Reader: ESU
    Reader->>Hold: released, then publish
    UI->>Reader: capture the grid
```

**The frame hold.** After each parse, under the terminal lock, the reader
records in the pane's `SyncHold` whether the parse ended inside an update.
`App::redraw` reads it under the same lock (`Terminal::frame_held`), so the
flag always matches the grid beside it. A held pane draws its last
`PaneSnapshot` again (cells, cursor, selection, images and scrollbar marks),
kept between frames by `app::frame_hold::SnapshotPool`. Publication follows
the same flag, so an open update wakes nothing and ending one publishes
exactly one redraw. A captured frame reads the pane's images before the
reader parses again (`Terminal::between_parses`), so a frame's images always
match its cells; held snapshots keep images weakly, so a deleted image is
freed at once.

Reusing the last frame, rather than copying the grid at BSU as kitty does,
costs one flag read per frame and nothing per BSU; many programs wrap every
frame in BSU and ESU, so a copy per BSU would sit on the parser's hot path.
The cost is that a pane with no frame of its own yet (a new tab or split) is
captured as it is, and a held frame whose size no longer matches is
recaptured.

**Bounds.** Terminal output is untrusted, so an update always ends at ESU, at
`SYNC_UPDATE_TIMEOUT` after the last BSU (enforced even while no bytes arrive,
and at once on EOF), or after 2 MiB parsed inside it; nothing is buffered. The
hold itself also expires a timeout after it began, so back-to-back updates
still paint regularly.

**User actions during a hold** follow the reference terminals where they
agree:

| Action | Kettle | Ghostty | foot | kitty | Contour |
|---|---|---|---|---|---|
| Resize that changes the grid | ends the update | ends it | ends it | ends it | keeps it |
| Viewport scroll | waits for the update | waits | waits | ends it | waits |
| Selection | waits for the update | waits | waits | ends it | waits |
| Find bar | searches the live grid; highlights may lead the held cells until the update ends | waits | draws the live grid | separate pager | waits |
| Tab switch, new split | last frame of the pane, or the grid as it is | last frame | — | copy from BSU | waits |

A resize releases the hold and asks the reader to end the update before it
parses anything after it, so a DECRQM after the resize answers `2`. Switching
the reader between child output and a local typed echo ends the update the
same way. Readers other than the renderer (ctl screen reads, search, links,
accessibility, session saves) read the live grid and may see a part-drawn
update for at most the hold.

## VT behaviour

The engine follows xterm and the DEC references; conformance tests pin the
details. The rules below cross modules or are easy to break:

- **Character protection** is separate from visual SGR attributes. DECSCA sets
  DEC protection and SPA/EPA ISO protection. DECSEL and DECSED honour it, and
  ISO protection also applies to EL, ED and ECH. Protected blanks count as
  occupied cells so reflow keeps them; overwriting a wide glyph clears
  protection from its erased half.
- **Rectangular operations** (DECCRA, DECFRA, DECERA, DECSERA, DECCARA,
  DECRARA) snapshot the source before writing, clip to the page (and, with
  origin mode, the scrolling region), treat partial wide glyphs as whole, and
  never move the cursor, history or retained graphics. DECSACE stream extent
  skips undrawn cells, tracked by a private drawn flag that leaves reflow
  unchanged. Blink is kept as an attribute but rendered steady.
- **Column editing** (DECIC, DECDC, DECBI, DECFI) shares the bounded
  horizontal-edit helpers with ICH and DCH, and invalidates only selections
  that intersect the affected cells. DEC mode 69 left and right margins clip
  movement and edits and scroll inside the rectangle without rotating rows
  into history; partial-width scrolls get their own journal event, and
  graphics move only when wholly inside it.
- **Reverse wraparound.** Mode 45 reverse-wraps across recorded continuations
  and mode 1045 also around the scrolling region; both need autowrap.
  Partial-width continuations use their own internal flag so they never join
  full rows on copy or reflow. Cell flags are 32 bits and the cell still fits
  its 24-byte cap on 64-bit targets.
- **Mode state.** XTSAVE and XTRESTORE keep one snapshot per implemented
  private mode in a bounded cache that RIS and DECSTR clear. Mode 41 opts into
  the MoreFix tab rule. DECBKM (67) overrides the configured Backspace binding
  until RIS or DECSTR, and saving then restoring an unnegotiated terminal keeps
  the configured binding. DECNCSM (95) stops DECCOLM clearing the screen;
  DECCOLM never changes pane or window geometry.
- **Keyboard locks and local echo.** KAM (2) blocks text, paste, IME and
  synthetic keys for the pane, and a locked keyboard returns the control
  `busy` error. Resetting SRM (12) attaches a bounded echo ticket to each
  accepted input: the input worker waits for the parser's receipt before
  writing to the PTY. The echo is parsed by a second processor in one-read
  pieces, so a pasted echo cannot hold the terminal lock for long, bypasses
  the graphics extractor and raw taps, and is never recorded. Raw
  `kettle exec` stdin ignores both modes.
- **Device reports** describe the emulated terminal (no printer, locator,
  macro space or multi-session transport) and honour the selected VT level.
  DSR 26 keyboard status is refused because the backend does not model the
  physical keyboard. DECSCL selects 7-bit replies only: replies travel as
  UTF-8 strings, so a request for raw 8-bit C1 replies is ignored.

### Unicode 18 grapheme cells

DECSET/DECRST 2027 switches extended-grapheme output, on by default
(`grapheme-clustering = false` starts terminals with scalar cells). RIS and
DECSTR restore the default captured when the terminal was created; a config
reload affects only new terminals. Changing the mode never reinterprets
existing cells.

The engine uses generated Unicode 18 segmentation and width tables and
passes every official GraphemeBreakTest vector, with its streaming boundary
state surviving PTY read splits. Every build graph pins `unicode-width` 0.2.3
for widths. The engine determines cluster boundaries independently of the
UI's `unicode-segmentation` crate.

- A cluster occupies its leading cell and a recorded wide spacer, with a
  bounded number of trailing scalars. Retention reserves slots for the first
  shaping base and its last variation selector or ZWJ tail, so overflow drops
  other scalars while boundary and width state keep advancing.
- Widths are capped at two. A spacing mark (Mc) after a base widens the
  cluster except after a final virama; VS16 widens and VS15 narrows a
  registered variation base only when it directly follows that base; emoji ZWJ
  chains keep the first emoji's width; regional-indicator pairs are two cells.
  Mode 2027 gives Prepend scalars and a few Indic and Khmer singletons one
  column, a terminal policy, not a Unicode requirement. Kettle also joins a
  Sinhala al-lakuna, ZWJ and consonant, which the pinned UCD does not.
- The first scalar's attributes apply to the whole cell. A width change
  repaints the cluster and its spacer, wrapping or clipping it as a unit.
  Cursor and grid edits end the append context, and REP repeats the whole
  cluster.
- The `GRAPHEME` cell flag survives copy and reflow without enlarging the
  cell. Shaping and the cursor anchor on the first spacing base
  (`grapheme_shaping_base_offset`), while emoji classification keeps
  `grapheme_base_offset`. Display fallbacks for unsupported clusters never
  change the stored text used by copy and search.

### Vi mode and copying

Vi mode stays inside `alacritty_terminal`: Kettle toggles `TermMode::VI`,
dispatches native `ViMotion` and renders the engine's own vi cursor and
selection, so viewport following, reflow, scrollback rotation and selection
invalidation stay consistent with the grid. The UI's `ViState` records only the
owning pane and whether visual selection is active; the kind (`v`, `V`,
Ctrl-v) is the engine selection's `SelectionType`. The renderer marks the mode
from `PaneSnapshot::vi_mode` with a chip (`scrollback::vi_mode_chip`) placed
only where `rect_covers_text` finds nothing under it, using the frame's bidi
layout (`PaneBidi`) in right-to-left rows.

Cursor defaults and clipboard padding policy stay in the engine; Kettle's
bounded copy helper applies the same policy to manual copy, copy on select
and vi yank.

## Search architecture

Search crosses the core, UI and renderer without materializing the whole
scrollback:

- **`kettle-core` owns matching.** `CompiledSearch` caps the query, compiles
  Rust regex syntax (retrying an invalid expression as an escaped literal) and
  runs `regex-automata`'s meta engine over a bounded grid adapter, keeping
  leftmost-first semantics and Unicode assertions. Engine sizes are capped and
  only the implicit whole-match capture is built; an expression over a cap is
  **Pattern too complex**, not Invalid pattern. `SearchPoint` and `SearchSpan`
  use signed lines so history rows are kept. Materialization maps soft wraps,
  wide cells, combining marks and ZWJ sequences back to grid spans. Empty
  matches are suppressed in the single pass, so a nullable alternative that
  wins can shadow a later consuming one. `search`/`search_with` run the find
  bar's exact-count scan (`SearchCountScan`) to the end, so tests and the fuzz
  harness see the same spans the bar counts.
- **`kettle-ui` owns interaction and scheduling.** Each `WindowState` has one
  search state and a per-pane query map; nothing is process-global.
  Navigation and visible highlights use separate `CompiledSearch` instances,
  so their work slices cannot discard each other's offsets. A scan token
  combines the pane's output generation, query revision and layout. Query
  changes and reflow restart from the viewport; plain output keeps the chunk
  cursor, so a continuously writing program cannot starve deep-history
  search. If output interrupts an explicit Previous or Next, the result stays
  Results limited until the user retries.
- **Work is hybrid and bounded.** Typing searches lines around the viewport at
  once; after a pause, and at once for Next or Previous, a resumable traversal
  walks history. Each event-loop turn holds the grid lock for about
  `SEARCH_TURN_BUDGET`, split between traversal and the exact count. Each core
  call has caps on text, inspected cells and logical lines, and returns an
  exact continuation at the next unscanned logical line without splitting one.
  A single soft-wrapped line past its own caps is an accuracy barrier:
  traversal stops and reports **Results limited** instead of a definite
  answer. Retained search memory is independent of history size.
- **`kettle-render` owns layout and drawing.** The bottom lane grows rows on
  narrow windows so every control stays visible without covering pane cells.
  Highlight projection consumes sorted spans in one pass with the visible
  cells. The bar shows statuses (Searching, Match, Wrapped, No match, Results
  limited, …) rather than an eagerly computed global count.

Closing the bar keeps the selected match on the same screen row, so the bar's
rows never make content jump. Wrap, case mode and invert persist through the
same config transaction as Settings. All editor and navigation input is
handled before pane encoding, so it never reaches the program in the PTY.

## Extended terminal colours

OSC 4 indices 256 to 260 and OSC 5 indices 0 to 4 alias five internal slots
for bold, underline, blink, reverse and italic colours, separate from the
256-colour palette and the dynamic foreground, background and cursor slots.
OSC 6 and 106 enable those attribute colour modes, all off by default. These
OSC resources survive RIS and DECSTR, like other OSC colours. Rendering
applies blink, bold, underline, then italic precedence without changing stored
cell attributes. Queries keep their original OSC prefix, index and terminator.

The colour parser also accepts the X colour spaces `rgbi`, `CIEXYZ`,
`CIExyY`, `CIEuvY`, `CIELab`, `CIELuv` and `TekHVC`, converting through a fixed
D65 white point and sRGB, not an X server's display profile. Each component is
length- and range-bounded and must be finite; an invalid specification leaves
the colour unchanged.

### Screen reverse video

DEC private mode 5 swaps the default foreground and background and the ANSI
pairs 0/7 and 8/15 in the colour table's display mapping; cell attributes and
other colours are untouched. OSC sets and queries address the displayed slots.
A theme cursor that matched the original foreground follows it. DECSTR keeps
mode 5, as xterm does, and RIS restores normal video.

## Transcript control stripping

`kettle-vt::control` owns the allocation-free streaming control kernel and
`kettle_vt::AnsiStripper`. `kettle exec` (including MCP `kettle_run`) and
session logs use that one stripper. `ControlParser` classifies each byte as
text or a typed control event, handles every control-string family and C1
introducers, and never lets a UTF-8 continuation dispatch a control. Its
64 KiB budget counts every byte after ESC; the overflowing byte is dropped and
a fresh ESC resets the budget.

The extractor and the private-output filter keep their own bulk scanners on
purpose: C1 introducers pass through, high bytes keep an escape prefix
pending, and private recovery begins after the bulk run that crosses its cap,
which depends on feed boundaries. Test-only probes in
`kettle-vt/src/control/tests.rs` pin each difference, so sharing the kernel
later has to change them on purpose.
