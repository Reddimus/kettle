# Terminal core

Part of the [Architecture overview](../ARCHITECTURE.md). How PTY output becomes terminal state: the per-pane data flow, scrollback storage, search, colours and transcript stripping.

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

The blocking PTY `read()` runs on a small pump thread so the parser thread can
still wake at a DEC 2026 synchronized-update deadline while no bytes arrive.
Their handoff is a four-slot synchronous channel with recycled 64 KiB buffers:
output flood applies bounded backpressure instead of growing an unbounded
queue. Pump-thread creation failure is logged and closes the pane through its
normal exit event instead of leaving the parser parked on a senderless channel.
The parser force-ends an omitted synchronized update at its deadline before
returning any simultaneously ready chunk, so a sustained output queue cannot
starve the flush. EOF/disconnect flushes immediately because no terminator can
still arrive. The parser then bumps the output generation and wakes the UI for
the now-visible frame after releasing the terminal lock.

### Output generation and grid reads

`Terminal::output_generation` is a cache-invalidation and paint-scheduling
counter, not an exact grid revision. Parsing can commit several grid chunks
before `publish_output_if_ready` increments it once and requests an output wake.
A reader between commit and publication can therefore see new cells with the
old counter. Publishing under the last grid lock would not make earlier chunks
in that read atomic, nor make a reader's separate counter and grid reads atomic.
The reader audit found a lost invalidation at the frame boundary. Previously,
`redraw` updated the link/search caches, then sampled a newer output generation
for the candidate frame. A grid commit could precede a cache check while its
publication followed that check. The cache kept its old result, but presenting
the later generation made the queued output wake look already painted. With no
other redraw source, the old links or search highlights could persist. The same
late cutoff could strand an accessibility update or an output-activity edge.
Moving only the writer's increment under a grid lock would not close the wider
race between those separate frame phases.

The frame now uses one generation cutoff before all pane maintenance and grid
captures. Each fresh snapshot retains that same cutoff; reused snapshots retain
their original cutoff. After presentation, a second generation check defers
another paint if publication raced any reader. This also covers publication
coalesced into an already-delivered wake before the late latch acknowledgement.
It follows the normal output-paint budget instead of opening an immediate
repaint loop. The grid itself stays protected by its mutex.

The individual readers behave as follows:

| Reader | Sampling and effect of an unpublished grid commit |
| --- | --- |
| Renderer snapshots (`App::redraw`, `PaneSnapshot::capture_with_card_marks`) | Samples the candidate generations before any pane maintenance or grid capture and commits them only for `FrameOutcome::Presented`. New cells captured under an old counter cause another paint after publication. A counter sampled before locking cannot describe cells newer than the captured grid: publication follows the corresponding grid unlock. |
| Context-menu snapshot reuse (`pane_snapshots_match_current_layout`, `stage_output_generations_for_frame`) | Can reuse old pixels during the interval, but stages the cached generations, including the previously committed background-pane values. The full-frame cutoff leaves publication pending and invalidates reuse; sampling a live counter after reuse would violate this rule. |
| Damage tracking (`Renderer::build_pane_cells`, grid glyph preparation) | Receives copied cells and compares row text/attributes and layout. It does not read terminal output generations or consume Alacritty damage. The UI's generation gate schedules frames; surface failures retain the prior committed generation. |
| Search (`App::update_search`, `search_step_match`, `CompiledSearch`) | Updates sample before the grid lock; navigation samples while locked. Existing UI highlights/focus can lag during the interval, then the frame retry observes the published token, clears them and restarts or verifies work. Core regex continuations additionally compare the materialized haystack and bounds, so a same-token in-place rewrite cannot resume offsets into old text. Output-drifted background jobs retain their documented quiet-verification/Results limited policy. |
| Links (`scan_links`) | Samples the generation before its grid reads. An unchanged key can briefly retain the previous links; a new scan can tag newer links with an old counter. The frame retry observes publication and scans again. Geometry and viewport movement have separate key fields. |
| Recording and session logging (PTY reader raw tap, `dispatch_output_chunks`) | Consume ordered raw byte queues before grid parsing. Neither uses a grid/generation pair; drain, backpressure and final-output acknowledgement govern delivery. |
| Control API (`ctl_read_screen`, `screen_text_of`, automation and command-result screen reads) | Copies cells, dimensions, cursor and selection under the grid mutex. No output-generation key is returned or used to suppress a read. Paging checks a content-derived snapshot identifier and rejects changed data between pages. |
| Accessibility (`accessibility_key`, `publish_accessibility_if_due`, `accessibility_tree`) | Samples the key before `screen_text` locks the grid. An unchanged key can briefly retain the prior tree; the frame retry observes the changed key and schedules another update. The update throttle retains a pending deadline, so throttling cannot consume the final change. |
| Output activity and scroll-on-output (`App::redraw`, `window_has_new_output`) | Compare the counter with the last observed/painted value. Publication follows mutation and precedes the wake, and the frame cutoff/recheck preserves a retry for delayed activity or scrolling. Hidden panes retain a dirty wake; GPU recovery rebuilds snapshots. |

Unlike that counter, the engine's `Grid::revision` is exact: every mutable
access to a row or cell, scroll, resize, reset and history change moves it,
under the grid mutex, and no two grids share a value. A double-click
(semantic) selection keeps the range it resolved to with the revision and
its ends, so `Selection::to_range`, which every frame calls through the
snapshot and the cursor layer, walks the grid only after a change.
Each walk (bracket match, and each end of the word) inspects at most
`MAX_SEMANTIC_EXPANSION_CELLS` (2^18) cells, so the walk after a change stays
about a millisecond whatever the history holds.

The required order is grid commit, generation increment, then gated wake.
A frame must retain the generation sampled before any dependent cache check or
capture, and recheck after presentation; reused snapshots retain their original
tag. Sampling a live generation after those reads could mark older state
current and lose an invalidation. The commit-hook search regression exercises
matcher tolerance with saved forward and reverse regex work before the real
publication helper runs. The UI frame regression exercises the lost link-cache
invalidation and the post-presentation retry under that interleaving.

### Scrollback row storage

The vendored `alacritty_terminal` grid keeps history in three tiers behind
`Storage` (see [compact scrollback design](../design/scrollback-compaction.md) and
[Performance](../PERFORMANCE.md)):

1. **Screen.** Visible rows store a full-width `Row<Cell>` for every column and
   are never compact, so code that slices a row (`row[..]`) is restricted to
   the screen (debug builds assert it).
2. **Bounded compact hot ring.** The newest `H = max(4 * lines, 256)` history
   rows stay in the grid's ring buffer as compact `Row<Cell>`s. When a scroll
   moves a row into history, it drops the trailing run of `Cell::default()`
   cells while keeping one default cell to stand for the run (a blank with a
   background, attribute, hyperlink, or combining marks stays). The full-width
   buffer returns to the cleared bottom screen row, while retired compact
   buffers join up to 32 spare allocations reused via `GridCell::take_cells`,
   `GridCell::clear_cells`, and `Row::recycle`. The hot ring absorbs `Line(-1)`
   writes and recent reflows so histories up to `H` rows cost no more than
   compact rows alone.
3. **Cold store (`grid/cold/`).** Rows scrolling past `H` leave the hot ring in
   order on the parser thread and are encoded as logical lines into immutable
   **format-2 blocks**. Each block holds three LZ4-compressed frames (stored raw
   when compression does not shrink them): a UTF-8 **text frame** with `\n`
   after a line's last record, a run-length cell-map **layout frame** with
   optional trailing-empty and extra-row tail fields, and an interned
   **attribute frame**, plus a per-block **link table** sharing the cells' own
   `Hyperlink` allocations. A block seals at 64 KiB of text, 256 KiB of
   attributes and links, 128 KiB of layout, or 4,096 records; long lines split
   into segments at 65,536 cells or 256 KiB of text. The decoder validates every
   varint, length, table index, and UTF-8 boundary and fails closed with no
   `unsafe` code. Whole-line positions, counts, and block prefix sums are 64-bit
   so signed `Line` coordinates, `history_size`, `history_origin`, and
   `display_offset` remain exact across eviction and resize. Eviction drops
   whole blocks or head-trims the oldest line by rows, and promotion moves only
   a bounded suffix of rows (`pull + H - hot` before a taller screen pull,
   `lines + H - hot` after widening), never whole long or open lines.

**Lazy column-change reflow.** On a width change between widths of at least two
columns, the open block seals and the cold pass recounts every regular cold line
from its layout frame alone (`grid/cold/rewrap.rs` and the direct layout-byte
fast path), decoding zero cells and building zero rows for ordinary lines. Lines
whose state differs from the natural layout (head-trimmed oldest line, cut
trailing blanks, erased continuation rows, or surviving printed leading spacers)
store a small entry in a per-block side table that drops once a later resize
makes the line natural again. If the newest cold line is open into the hot ring,
`step_open` decodes only the blocks overlapped by its sub-row carry (or lone
leading spacer) to seed the hot pass, passing `rows_above` so screen-fill
padding and cursor math match the full history. Irregular lines (such as stray
`WRAPLINE` from `DCH`/`ICH` on wrapped rows) and the line immediately following
each irregular run fall back to the grid's own reflow loop (`reference.rs`).
One-column and non-reflowing resizes promote cold history into the ring first.
Clearing partial wraps bumps a per-block epoch instead of scanning cold history.

**Reads and fixed read memory.** Per-frame viewport readers (`display_iter`, the
inline-card band around the viewport, and placeholder scanning) still index
`grid[line]` directly: every `&mut` path that moves the view or the content
under it fills a **view window** holding owned `Row<Cell>` copies for the
viewport plus 16 rows on each side, pinning no blocks. Code that walks history
reads through `Grid::with_row`, `visit_rows`, `visit_rows_rev`,
`visit_cells_after`, `visit_cells_before`, `row_end`, `row_ends`,
`row_occupied`, and `row_is_clear`: the engine's copy, searches, and vi motions,
as well as Kettle's find-bar search, row and logical-line text, screen-reader
output, quick-select hints, Smart Selection, links, session save and reflow
boundaries, control-API scrapes, and command marks. Metadata calls answer from
layout records, and `visit_rows` decodes one block at a time into a single
reused scratch row. Read caches are allocated lazily on the first cold read
(keeping the store's fixed footprint at or under 1 KiB per pane): a hard
**2 MiB LRU decoded-block cache** (blocks larger than 2 MiB are used from
scratch and not cached) and a 1 MiB parsed-layout cache. Direct `Index<Line>`
access to a cold row outside the view window falls back to a **bounded arena**
holding at most `lines + 32` rows (cleared on the next mutation, counted by
`Grid::cold_fallback_reads`, and debug-asserted against overflow; deep readers
never hit it).

`scrollback-bytes` still derives the history line cap from the screen's
full-width inline-row estimate, keeping the retained line count unchanged while
cold compression stores ordinary lines in far less memory (see
[CONFIG.md](../CONFIG.md) for the separate per-cell and OSC 8 bounds).

OSC 8 links live outside cells as shared allocations (`Hyperlink`), capped at
4,096 bytes for the URI and 256 bytes for the `id` (`MAX_HYPERLINK_URI_BYTES`,
`MAX_HYPERLINK_ID_BYTES`). A URI over `MAX_HYPERLINK_URI_BYTES` or an
over-budget link is refused with a shared empty `Hyperlink::refused` sentinel
rather than truncated, while an `id` over `MAX_HYPERLINK_ID_BYTES` is dropped
and replaced with a generated id. Each pane's `HyperlinkBudget` charges each
kept link its URI, `id`, and 128 bytes of overhead up to `scrollback-bytes`
(unbounded when `0`). Cold blocks track live records per link and prune dead
links across eviction, promotion, narrowing, and trimming without decoding,
returning charges as soon as the last live cell holding a link leaves history
(including immediately on clear or reset).

### Output paint pacing

Output paints at most once per frame budget, derived from the monitor's
refresh rate (`output_frame_budget_for_refresh`). Under a sustained flood the
budget stretches to about 30 and then 20 frames a second
(`effective_output_budget`), so fewer snapshots take the `Term` lock the PTY
reader needs. A paint counts toward the flood only while some pane's parser
is behind its output (`PtyReadProgress::pending_chunks`): output parsed as it
arrives, such as a program redrawing the whole screen 60 times a second,
paints at the monitor's rate.

### Typed echo

Output within `TYPING_ECHO_WINDOW` (150 ms) of a keystroke skips the output
coalescer and requests a redraw at once. `request_redraw` is not paced to the
display on macOS: winit dispatches the redraw in the same run-loop pass, and
the Metal surface presents FIFO with up to three drawables. A shell that
answers one key with two writes therefore gets two frames, and the first stays
on screen for a whole refresh. zsh-autosuggestions in its default async mode does
this on each key that changes the suggestion: the first write erases the old
gray suggestion, the second, about a millisecond later, draws the new one.

`crate::typed_echo` handles it in two parts. Each output publication is
stamped in the pane's `OutputWakeGate`, waking or not
(`Terminal::output_published_at`). The PTY reader stores the stamp before the
`Release` increment of the output generation, so a reader that acquires a
generation and then reads the stamp gets that publication's time or a later
one's. The diagnostics then judge splits by publication time, not by when the
UI thread sees a wake, which can be after a whole frame of rendering. A
frame's generations are sampled under each pane's terminal lock during
capture, because the staged cutoff above predates the capture.
`ui_geometry.typed_echo` reports the counts.

Both parts follow one keystroke at a time. `note_keystroke`, which every
keystroke stamp goes through, records the panes the key reached. It keeps
only those that took typed text (a printable character or a backspace,
`typed_echo::is_typed_text`) and whose output the window had all painted. A
paste of any length, and keys replayed in one block after a paste, are never
typed text. An echo is the first wake that carries new output of one of those
panes, so output from a sibling pane, and type-ahead into a pane that is still
printing, are neither counted nor learned from. Enter, Tab, arrows and control
keys are left out too: Enter prints a newline, runs the command and draws the
prompt in separate writes in any shell, so learning from it would settle every
shell.

On macOS, a pane whose typed-text echo split within `ECHO_SETTLE` (3 ms) keeps
its later typed-text echoes settled for `SPLIT_MEMORY` (5 s). Such an echo is
held at its first wake instead of painting at once. It paints when the UI
thread handles the wake its second write raises, or at its first wake plus
`ECHO_SETTLE`, whichever comes first.

The settle is event-driven:
- `note_keystroke` records each followed pane's output generation with the
  key: the key's baseline.
- The first wake leaves the pane's output latch closed. Arming the settle
  reopens it (`plan_typed_echo_paint`), acknowledging first and reading the
  generation after, so the second write either shows in that read or raises
  a fresh wake.
- The typed Wakeup arm hands each wake to the armed settle. Once every
  learned pane the key reached is two publications past its baseline, the
  frame is requested (`settled_early`). That includes a pane of a broadcast
  that had not published yet at the first wake, whose latch each wake
  reopens until it completes. A pane whose echoes do not split is not waited
  for.
- If every write landed before the UI thread reached the first wake, the
  echo paints at once without arming, and counts as neither kind of settle.
- `about_to_wait` waits once, for the deadline. No step polls the
  generations.
- The probe never saw more than two writes for one key. A third would land
  after the paint and count as an intermediate frame.

Reopening the latch early keeps the output coalescer's latch rule. The latch
gates wakes, not output, so opening it early can add a wake but never lose
one. It is reopened only inside the typing window, where the coalescer is
already bypassed, and only for panes still short of their second write: at
most two extra wakes per pane and keystroke. The app's shared wake latch is
cleared before each Wakeup fans out, so a publication during that Wakeup
queues the next one. The redraw still acknowledges every pane before its
snapshot; that leaves an open latch open and clears a pending one, as for
any wake that races a frame.

Counting publications cannot tell whose they are:
- A key sent before the previous key's echo in that pane had published
  shares its baseline. The previous echo's write would be counted as this
  echo's first, and this echo's own first write as its second. zsh-autosuggestions does this in a burst, cancelling one
  key's suggestion fetch when the next key arrives. `key_sent` marks such a
  pane's baseline uncertain, and only the deadline releases its settle.
- The settle can still reach two publications before the echo's second write.
  The first write can be split across two PTY reads, each of which
  publishes. The previous key's late write, its suggestion arriving after
  this key went out to a pane that looked quiet, can land after this key's
  baseline. An asynchronous prompt redraw, such as a theme's async git
  status, can publish in between. Each releases the settle early, and the
  echo's real second write then paints in a frame of its own, as without the
  settle. Releasing at the number of publications seen when the pane's split
  was learned was considered and not adopted: it cannot tell those
  publications apart either.
- A later keystroke whose echo joins the armed paint adds its learned panes
  to the armed key's, and the paint then follows that keystroke. It waits for
  every pane of both keys, so neither echo paints half-written.
- A pane that closes mid-settle is never complete, and the deadline paints.

An echo that arrives in one write still waits the full `ECHO_SETTLE`: until
the deadline nothing tells it apart from the first half of a split. In the
live A/B below, about three in four typed echoes in a learned pane were
single writes, so early release shortens only the remaining quarter. Shells
that write each echo once never arm the settle and pay nothing.

A deadline scaled to the pane's recent split gaps (twice the largest in the
last 5 s, between 1 and 3 ms) was considered and not adopted. On a replay of
the headless probe (792 keys, runs concatenated per key gap, so the 5 s window
spans runs), it shortened the deadline for 190 of 787 keys in learned panes,
saving about 0.28 ms per single-write echo. It also let 7 of 187 split echoes
outlast their deadline, against 4 with the fixed 3 ms.

The settle is a single phase (`Idle`, `Armed { deadline, key }`, `Queued`)
with these rules:
- The deadline is never extended. A deadline that is due counts as the
  deadline (`settled_echoes`), even if the echo has also completed, whether
  `about_to_wait` or a wake finds it.
- `about_to_wait` checks it under the coalescer's guards. With nothing
  pending the check returns before them. A hidden window or a pending frame
  recovery cancels it rather than waking for a redraw that would return
  early. A settle that already requested its frame was counted when it
  requested it. While armed it asks for one wake, at the deadline, never
  sooner than 100 µs from now, so a timer that fires early cannot spin the
  loop.
- `Queued` ends when the next redraw callback begins, even one that returns
  early, so a failed redraw is not retried every turn.
- A typed wake that finds it `Queued` requests the redraw again.
- Output after a later keystroke that would not settle on its own (Enter,
  Tab, a key into another pane) paints at once instead of waiting for the
  armed paint. A paste is not a keystroke: it never arms the settle, and its
  output takes the ordinary output path.

A live A/B on macOS measured the fixed 3 ms settle, before early release. It
ran on 2026-11-13 at 60 Hz, in oh-my-zsh with async zsh-autosuggestions, with
keys paced 33 and 50 ms apart. Each build ran 8 runs of 132 keys on
suggestion-changing text and 8 on text that matches no history; the
autosuggestions figures below are from the first set. It confirmed both
effects:
- Without the settle, about one intermediate frame reached the screen per
  split echo: 244 over 238 split echoes.
- With it, 12 over 235 (0.05 per split, 95% fewer), and frames per echo fell
  from 1.30 to 1.08. The residue is about one per run: the first split after
  a cold start, which is not settled by design.
- Plain zsh never split and never settled (0 settles in 1042 echoes).

The A/B also found the cost. In the autosuggestions shell, 99% of echoes on
suggestion-changing text were settled, each waiting the full 3 ms, single
writes included. That failed the preregistered criterion of no cost for
single-write echoes. Early release was added after the A/B, first by polling
and then event-driven as described above. Neither has been measured live, so
how much sooner a split echo paints is not known.

`ECHO_SETTLE` comes from a headless PTY probe of oh-my-zsh with
zsh-autosuggestions: 97% of 192 split echoes spanned 3 ms or less. It stays
below the 4 ms minimum output budget. Windows keeps the immediate path, since
its timers are too coarse for the deadline. X11 and Wayland keep it too until
it is measured there.

### Character protection

A cell's protection bit is separate from its visual SGR attributes. DECSCA
selects DEC protection, while SPA/EPA select ISO protection; the terminal
tracks the current erasure policy as xterm does. DECSEL and DECSED honor the
bit, and ISO protection also applies to ordinary EL, ED and ECH. Selective
display erasure acts on the visible grid without rotating rows into history;
the existing ordinary ED path remains in use when ISO protection is inactive.
Text protection does not attach a protection attribute to image placements.

Protected blanks count as occupied cells so reflow preserves their attributes.
Overwriting a wide glyph clears protection from its erased counterpart instead
of retaining a protected blank. Cursor save/restore carries the attribute;
RIS and DECSTR reset the current protection state. Erasure remains inclusive
of the physical cursor cell when autowrap is pending.

### Rectangular text operations

DECCRA snapshots a source rectangle before writing its destination, including
cell colours, protection, combining marks and hyperlinks. Both rectangles use
the active text page; page numbers clamp to that single page. Defaults and
oversized coordinates clip to the page, with origin mode translating and
limiting coordinates to the scrolling region. Margins otherwise do not clip
rectangles. These controls leave the cursor, pending wrap and history alone.

DECFRA accepts the DEC ASCII/Latin-1 ranges and fills cells using the current
rendition. DECERA erases character attributes using the current erase
background, regardless of protection. DECSERA preserves visual attributes and
honors DEC protection, while ignoring ISO protection. Partial wide glyphs are
cleared as whole glyphs; copying a partial source glyph produces a blank.
Replacing a wrapped wide glyph also clears its linked leading spacer without
changing unrelated preceding-row protection. Destination line-wrap attributes
remain in place. The controls operate on text cells; they do not duplicate or
relocate retained graphics placements. VT levels below four ignore them.

DECCARA and DECRARA change cell rendition without changing cursor state,
text, colours, protection, hyperlinks or retained graphics. DECSACE selects
stream extent (0/1) or rectangular extent (2). Stream changes skip undrawn
cells, including trailing blanks created by ordinary erasure. Printed spaces,
interior erasures, rectangular fills/erasures/copies and alignment cells are
included. Rectangle changes include blank cells. A private drawn flag records
this distinction without changing the existing trailing-blank reflow policy.
The blink attribute is retained by SGR, attribute operations, copies and
reports; text continues to render steadily. Slow and fast blink share this
protocol attribute. RIS and DECSTR reset the selected attribute extent.

XTSAVE and XTRESTORE retain one snapshot per implemented private mode. Unknown
modes, fixed modes, cursor-save actions and parser-owned synchronized updates
are excluded. Repeated saves replace the prior value and resets clear the
cache. Mode 41 explicitly negotiates the MoreFix tab rule: enabled wraps then
advances to the next tab, disabled leaves a pending wrap untouched. Before a
program negotiates mode 41, Kettle retains its existing wrap-only tab rule.

DECNKM (66) and DECKPAM/DECKPNM operate on the same keypad flag. DECBKM
(67) selects BS or DEL for legacy Backarrow input, for both native keys and
`send_keys`. Its explicit negotiation overrides the configured startup
Backspace binding until RIS or DECSTR; Kitty and modifyOtherKeys sequences
retain their protocol encodings. Mode save/restore retains both the live
Backarrow value and its negotiation flag. Saving and immediately restoring an
unnegotiated terminal preserves the configured startup binding. The bounded
mode cache stores Backarrow's two flags and MoreFix's optional negotiation
state alongside ordinary boolean mode snapshots; RIS and DECSTR clear it.

DECNCSM (95) is available at VT level 5. It suppresses the display-clear
side effect of DECCOLM while retaining its cursor home and full-width/full-
height margin reset. In lower conformance levels the mode is unrecognized.
Without it, clearing also invalidates visible selections and retained graphics;
with it, wide cells, text selections and graphics survive. DECCOLM never
changes the pane or window geometry. RIS and DECSTR clear DECNCSM.

Device reports describe the emulated terminal: no printer, locked user-defined
keys, no DEC locator, zero macro space, no link
errors and no DEC multi-session transport. Reports honor the selected VT level.
DECRQSS reports the normal display and absent status line. Recognized fixed
ANSI modes and horizontal cursor coupling report permanently reset; unknown
modes remain unrecognized. Identity, checksums, title disclosure and window
geometry policies are unchanged. Keyboard hardware status (DSR 26) is refused:
the backend does not model the physical language, readiness or DEC keyboard
type described by the [DEC keyboard report](https://vt100.net/docs/vt510-rm/DSR-KBD.html).

ANSI KAM (2) inhibits text, paste, IME commits and synthetic key batches for
the target pane. App actions, including Reset terminal, remain available.
Mouse and focus reports, terminal replies, and releases for previously sent
presses retain their existing routes. A locked keyboard returns the existing
`busy` control error without consuming completion or input generations.
Startup and RIS unlock the keyboard; DECSTR also unlocks it.

ANSI SRM (12) is set by default: keyboard input is sent without local echo.
Resetting it attaches a bounded echo ticket to each accepted input message.
KAM and SRM are checked together under the terminal lock, held through the
non-blocking queue commit; completion uses the same admission transaction.
The terminal lock is released before completion effects are classified.
The input worker submits that ticket to the parser and waits for its receipt
before its first PTY write. Refused or discarded queued messages have no echo;
queue depth and byte bounds are unchanged. The echo shares the input's byte
allocation, and the reader parses it from there in pieces of one PTY read
(64 KiB), taking the graphics gate and terminal lock for one piece at a time,
so a pasted echo of any size leaves redraws and new input waiting for one
piece at most. The receipt follows the last piece. Only the first echo allocates a
second VT/UTF-8 processor, so a partial child control cannot absorb typed text.
Switching sources ends the prior source's synchronized update before the
other stream mutates the shared grid; an idle source retains the ordinary
parser deadline. Hard reset invalidates the other stream's unfinished parser
state, including a reset followed by re-enabling echo in the same read. Echo bytes bypass the child graphics extractor and private
raw-output taps. Session logs and recordings continue to capture child output
without implicitly recording keyboard input. DECSTR preserves SRM; RIS sets it.
The input owner explicitly enables these modes through runtime capabilities.
Raw `kettle exec` stdin remains a PTY transport: KAM reports permanently reset
and SRM permanently set, and attempts to change them are ignored.

### Column editing and reverse wraparound

DECIC and DECDC shift columns across the scrolling region only when the
cursor begins within both sets of margins. DECBI and DECFI move by one
column or, from any line, shift the region at its horizontal edge. They use
the same bounded horizontal-edit helpers as ICH/DCH, retaining wide-cell
pairing, cursor state, surrounding columns and history. Intersecting
selections, including a linked leading spacer in history, are invalidated;
selections outside the affected cells survive. Linked spacers are retired
before any row shifts, and DECBI uses physical single-column movement
independently of reverse-wrap modes.
Rectangle selection invalidation also follows affected cells rather than
whole rows. Retained image placements stay anchored.

Mode 45 reverse-wraps across recorded line continuations; mode 1045 also
wraps around the scrolling region. Both require autowrap. A pending forward
wrap consumes the first backward step. RIS and DECSTR reset both modes,
and DECRQM reports them. Partial-width continuations use a separate internal
flag, so they do not join full rows during copying or reflow. Its position
follows horizontal margin changes while its logical line state survives.
Rectangle operations retain destination continuation state and omit source
continuation annotations. Cell flags use 32 bits with the legacy bit values
unchanged; the cell still fits its existing 24-byte cap on 64-bit targets.
Control snapshots retain their existing Boolean attribute fields.

### Unicode 18 grapheme cells

DECSET/DECRST 2027 enables/disables extended-grapheme output; DECRQM reports
its current state. New terminals enable it by default. Set
`grapheme-clustering = false` to start new terminals with scalar cells instead.
RIS and DECSTR restore the configured default captured when the terminal was
created. Config reloads affect only future terminals, preserving both the live
mode and reset default of existing terminals. It is separate from saved cursor
state. Changing the mode does not reinterpret existing cells. With the mode
disabled, output keeps its per-codepoint layout.

The engine uses generated Unicode 18 GCB, InCB, Extended_Pictographic,
Emoji_Modifier_Base, emoji-variation base and joining General_Category=Mc tables,
plus the Mc intersection with Indic_Syllabic_Category=Virama or Invisible_Stacker,
with all 853 official GraphemeBreakTest vectors. Its finite streaming boundary
state survives PTY splits independently of retained text. The product, vendor
validation and fuzz graphs all pin Unicode 18 width tables in `unicode-width` 0.2.3;
the Unicode 17 segmentation dependency used by other interfaces does not decide
terminal cluster boundaries.

A cluster occupies its leading cell and its recorded wide spacer, with at most
30 trailing scalars in the existing cell extra storage. Until the first shaping
base arrives, retention reserves three slots for that base and two presentation
tails. Excess prefix scalars are dropped, preserving the retained text order.
The first base then stays before the final two slots, so later variation
selectors and ZWJ/spacing tails cannot evict it. Base-led clusters retain the
full existing capacity. Beyond the cap, the latest variation selector or ZWJ
and its following spacing scalar replace the final slots; other excess scalars
are dropped while boundary and width state still advance. The pure cluster-width
calculator and streaming input share the same finite width accumulator. A
General_Category=Mc mark after a measured base makes the cluster two cells,
except for the generated Virama/Invisible_Stacker intersection: a final virama
adds no column. InCb is unchanged; Grantha's InCb=Extend virama does not become
a conjunct linker. Other positive-width scalars add their widths, capped at two,
including Indic consonants after a virama and the Thai/Lao Lo spacing vowels. Emoji ZWJ chains
keep the first emoji's width, and regional-indicator pairs remain two cells.
VS16 widens a registered variation base only when it immediately follows that
base and the base contributes to the cluster width. An immediately following
VS15 narrows a contributing two-cell registered variation base to one cell,
including East Asian Wide bases. The accumulator retains the preceding width,
also capped at two, so narrowing preserves other contributions such as Prepend
number signs before applying the cluster's two-cell cap. Intervening scalars
end selector eligibility even when they exceed the retained-text limit.

Mode 2027 gives each GCB=Prepend scalar, U+A8FA DEVANAGARI CARET, U+17A4 KHMER
INDEPENDENT VOWEL QAA and U+17D8 KHMER SIGN BEYYAL a one-cell contribution,
matching the selected application-side width reference for these singletons.
This is terminal policy, not a Unicode column-count requirement or a promise of
arbitrary `wcswidth` string equality: the cluster cap remains two cells. The
legacy mode-off path keeps `unicode-width` scalar contributions. Shaping-base
selection remains separate: Prepend anchors to its following base, A8FA is a
spacing base for stored `GRAPHEME` cells, and soft hyphen keeps its previous
formatting-base behavior. The renderer uses `grapheme_shaping_base_offset` only
for those cells' prefix and cursor anchors. Raw row graphemes and emoji
classification keep `grapheme_base_offset`'s scalar-width base selection, so a
zero-width A8FA attached in scalar mode cannot change emoji font selection or
ink fitting. Stored cell metadata selects this distinction after mode changes.

An unattached Fitzpatrick modifier forces a new two-cell cluster and resets
the boundary context. Emoji modifier bases and Extended_Pictographic bases
retain their attached modifiers. One additional terminal tailoring joins a
Sinhala al-lakuna + ZWJ + Sinhala consonant continuation (including
rakaransaya): the pinned UCD excludes Sinhala consonants from InCB=Consonant.
The unmodified UAX boundary state still passes the official vectors.

The first scalar's attributes apply to the whole cell. A changed width
repaints the anchor and its spacer, wrapping the complete cluster when needed
and inserting only the additional spacer in insertion mode. At a nonwrapping
right edge, an already-placed narrow cluster stays clipped with its actual
text, without a synthetic selector or an orphan wide cell. Narrowing clears
the spacer, backs up the cursor, cancels pending wrap and removes only the
extra inserted cell in insertion mode. DECSLRM bounds all these operations.
Cursor/grid edits and ignored Unicode controls end
the append context. The ASCII cluster shortcut commits its boundary and width
state after writing the base, so insertion and bottom-margin scrolling cannot
clear the newly opened cluster. REP repeats
the complete retained cluster and leaves its final cell open to combining input.

The `GRAPHEME` cell flag survives copying and reflow without enlarging the cell.
Rows containing these cells carry explicit grid ownership through shaping
metadata, including neighboring legacy cells. Mode 2027 flags every printed
cell, so on the grid renderer a row whose cells are all single ASCII scalars,
which draws the same either way, is shaped as a whole instead; per-cell spans
make shaping a row several times dearer. Prefixes remain in their original
text order; shaping and cursor overlays anchor the first spacing base, and word
and bracket navigation classify that base. Both renderer settings use those
positions for stored clusters even after mode 2027 is disabled. Legacy rows
without grapheme metadata retain continuous glyph positions when another row
in the pane contains a cluster. The row key
includes that geometry. Unsupported joined emoji use one replacement glyph
instead of decomposed images. VS15 selects a verified monochrome face, with a
replacement when none covers the cluster. These display fallbacks preserve the
stored text for copying and search. Cluster ink and its cursor overlay stay
inside the reserved columns; cached cursor frames use the row's actual display
choice. Fallback checks rasterize without populating another unbounded bitmap
cache and run only for changed rows.

### Synchronized output

A DEC 2026 synchronized update (BSU `CSI ? 2026 h` … ESU `CSI ? 2026 l`)
pauses only what reaches the screen. The vendored `vte` parses the update as
it arrives, so text, graphics, OSC 133 marks, titles and notifications apply
in wire order, and every query inside it (DECRQM, DSR, DA1, kitty `a=q`, …)
is answered at once from the state at its place in the stream. A cursor
position report counts the text the update drew before it, and DECRQM 2026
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
`App::redraw` reads it under the same lock when it would capture the pane
(`Terminal::frame_held`), so the flag always matches the grid beside it. A
held pane draws its last `PaneSnapshot` again: cells, cursor, selection,
images (`PaneSnapshot::images`) and scrollbar marks. Snapshots now stay with
their pane between frames (`app::frame_hold::SnapshotPool`). Publication
follows the same flag, so an open update wakes nothing, and ending one
publishes exactly one redraw. A hold lasts until the reader publishes a read
that ended outside every update: the extractor splits a read around the
controls it handles, so one read can end an update, report progress and open
the next, and none of those parses ends the hold on its own.

A captured frame reads the pane's images before the reader parses again
(`Terminal::between_parses`): the reader changes the grid and the image
registries under one gate, so a frame's images always match its cells.
Snapshots keep their images weakly. A held frame draws those still alive,
while images a program deletes, or byte-quota eviction removes, are freed at
once, even in a hidden window. A cursor blink, typing, another pane's output,
an overlay fade or the quick terminal's slide redraw the window without
showing a half-drawn update.

The hold reuses the frame the pane last drew rather than copying the grid at
BSU, as kitty does. Many programs wrap every frame in BSU and ESU, so a copy
per BSU would run on the parser's hot path: a snapshot capture of a 187x51
pane costs about 2.2 M instructions (`render/snapshot/full_screen`), some five
times what parsing a full-screen repaint does (`core/stream/full_redraw`).
Reuse costs one flag read per pane per frame and nothing per BSU. What it gives up: a pane with no
frame of its own yet (a tab just shown, a new split) is captured as it is,
since there is no earlier frame of it to keep, and that capture is then held.
A held frame whose size no longer matches the grid is recaptured.

**Bounds.** Terminal output is untrusted, so an update always ends:

- at ESU (any `CSI ? … 2026 … l`);
- at the 150 ms `SYNC_UPDATE_TIMEOUT` after the last BSU, enforced by the
  reader even while no bytes arrive, and at once on EOF;
- once 2 MiB have been parsed inside it. The parser keeps only a byte count:
  nothing is buffered, and each processor no longer allocates the 2 MiB
  buffer upstream `vte` held updates in.

Ending an update resets mode 2026, releases the hold and publishes. The hold
itself also runs out 150 ms after it began, even when updates follow one
another so closely that no read ends between them, or a repeated BSU keeps
moving the parser's deadline. It then stays released, and the pane shows its
live grid, until the hold ends. A stream of back-to-back updates faster than
the reader therefore paints at least every 150 ms, though such a frame can be
part way through an update. Ghostty and foot, which also stop drawing during
an update rather than copy the screen, draw only when a frame happens to fall
between two updates; their one-second timeout restarts at every BSU.

**User actions during a hold** follow the reference terminals where they
agree:

| Action | Kettle | Ghostty | foot | kitty | Contour |
|---|---|---|---|---|---|
| Resize that changes the grid | ends the update | ends it | ends it | ends it | keeps it |
| Viewport scroll | waits for the update | waits | waits | ends it | waits |
| Selection | waits for the update | waits | waits | ends it | waits |
| Find bar | searches the live grid; highlights may lead the held cells until the update ends | waits | draws the live grid | separate pager | waits |
| Tab switch, new split | last frame of the pane, or the grid as it is | last frame | — | copy from BSU | waits |

The other terminals' entries come from their sources (2026-12). Where they
have no handler for an action, the entry follows from where their renderer
stops drawing during an update.

A resize releases the hold at once and asks the reader to end the parser's
update before it parses anything after it, so the resized grid shows
immediately and a DECRQM after it answers `2`. Switching the reader between
the child's output and a typed echo ends the open update the same way.

Readers other than the renderer (`kettle ctl` screen reads, search, links,
accessibility, session saves) read the live grid, as before, and may see a
part-drawn update for at most the hold.

Output-trigger snapshots drain a separate bounded copy of the terminal's row
mutation journal under the grid lock. Consumed matches move with retained rows
inside scroll regions; rows lost from a region lose their consumed spans.
Full-screen scrolling into history retains the absolute document identities.
If this journal overflows, previously consumed text stays suppressed regardless
of its position until a later screen reset or cache eviction, since lost
movements cannot prove a new occurrence.

DEC mode 69 enables left/right scrolling margins. The engine clips cursor
movement and edits to the applicable margins and applies vertical scrolls
inside their rectangle without rotating whole rows into history. A wide glyph
straddling a boundary is cleared as a unit, including its outside half, so the
grid retains valid lead/spacer pairs. Partial-width scrolls have a distinct
journal event carrying both column bounds; ordinary scrolls also carry those
bounds while mode 69 is enabled, even when they span the full page. Graphics
replay moves and vertically clips only placements wholly inside that rectangle.
Images crossing a margin stay stationary, as with top/bottom margins. Text
selections outside the rectangle survive; intersecting selections are cleared.
Partial-width wrapping does not join whole rows for reflow or copying.
Seven-bit DECSCL selections reset terminal state and gate these margins at
level 4; DECRQSS reports the selected level and seven-bit encoding. The reply
transport remains UTF-8 strings, so requests for raw eight-bit C1 replies are
ignored without changing the selected level or clearing terminal state.

The optional raw-output tap has an explicit delivery policy. Lua output hooks
use a bounded best-effort sender and may drop under plugin backpressure;
recording and `kettle exec` use lossless delivery. `kettle exec` pairs that
policy with a four-slot queue, so a slow stdout pipe blocks the PTY reader before
it takes the terminal lock and bounds memory without creating a lock cycle.
Terminal construction starts that reader first and waits for the pump before
spawning the child. A thread can still be descheduled between announcing
readiness and entering `read`, so Unix hands Kettle's parent-side slave
descriptor to the pump after spawn. The pump retains it until it reads the first
bytes, or a non-reaping child-status probe proves the command exited silently.
This makes short-command capture an ownership guarantee rather than relying on
the scheduler or the OS to retain output written before a read is pending.
The spawned child marks every descriptor it inherited above stderr
close-on-exec before `exec`. macOS asks the kernel which descriptors are open
instead of trying each number up to the soft limit, so a pane opens just as
fast when Kettle inherits a 1,048,576-descriptor limit from its launcher.
If that list is unavailable or full, macOS sweeps to `kern.maxfilesperproc`;
lowered process limits cannot exclude descriptors that are already open.
Rendered stdout commands cross a second four-slot queue to a dedicated writer,
keeping blocking OS writes off the lifecycle thread. The writer hands each
rendered command to the sink in one `write_all`. The Unix sink is an unbuffered
descriptor, so a `--json` event costs one syscall rather than the roughly 30
that `writeln!` of a `serde_json::Value` issues (one per formatter piece), and a
stop has one write to interrupt. It can still cut a line whose write is blocked
in the OS when `process::exit` runs. Events serialize from borrowed structs into
a reused line buffer, and a chunk that is already valid UTF-8 is borrowed rather
than copied. The structs declare their fields alphabetically, so each line keeps
the sorted keys and exact bytes the `serde_json::Value` maps they replaced
produced, now that Kettle's JSON maps keep insertion order instead. The lifecycle counts
admitted commands and polls their completion plus the final flush/join; timeout
and cancellation therefore remain observable after child exit, while ordinary
completion still drains losslessly. Between turns the lifecycle waits on the
raw-output and event channels, or on the writer queue when that is full,
rather than sleeping a fixed 8 ms: each macOS PTY read is at most 1 KiB, so a
fixed sleep per drain capped output near 0.35 MiB/s. The wait still returns
within 8 ms to keep timeout and cancellation checks on schedule.
Every stdout write and flush returns through a worker-outcome channel to the
lifecycle thread. A genuine write/flush failure is not an abandonment: Kettle
diagnoses it on stderr, terminates and reaps the owned process scope, finalizes
any recording, and returns 74 (`EX_IOERR`) when teardown is verified (125
otherwise) instead of the child's status. A deadline
that finds a merely stalled consumer retains the separate bounded-abandonment
contract and its `stdout was not fully delivered` warning, and returns 124 when
teardown is verified even if the direct child already reported success: the
deadline covers the complete lossless-delivery operation. On a stop the
lifecycle queues the final Finish command when nothing is held back ahead of
it and waits at most `FINAL_WRITE_GRACE` (250 ms) for the worker to confirm
it. The worker confirms only after writing and flushing Finish, which follows
every earlier command, so confirmation proves the consumer took all output,
including the JSON exit event, before `process::exit`. The warning fires
exactly when that confirmation does not arrive.

PTY completion is a separate platform contract. The core reader publishes
`Reading`, orderly `Eof`, sticky `Failed`, or `EofTimeout` before its sole
raw-output sender drops, so a disconnected channel cannot relabel an
unexpected read error as success. Failure does not discard earlier admitted
chunks: completion waits for the parser handoff, raw channel, and stdout worker
to drain, then returns 125.
If the parser itself disappears while its source counter still names work only
that parser could retire, the disconnected transport fails immediately rather
than preserving an impossible pending count forever.
Unix construction closes a separate race before this completion policy begins.
The pump is running before the child is spawned, then retains Kettle's slave
descriptor. On macOS it keeps it until the direct child has exited and nothing
is left to read on the master: the last close of a slave there can discard
output still unread, since an exiting child waits about half a second for the
reader and then drops its tail, so a reader that had fallen behind lost a
program's last output while the descriptor went at the first read. Holding it
keeps the child's own close from being the last; once the exit is seen and the
master is empty, the pump releases it and EOF follows, or the bounded wait
below covers a descendant that keeps its own slave open. While it is held, an
exiting child waits for its unread output without limit, and SIGKILL does not
end that wait, so a child whose output is stopped (Ctrl+S, `tcflow`) stays in
its exit until output resumes; a keypress resumes it under the default
`ixany`. A session leader with stopped output waits the same way while a
descendant holds the slave, even with no descriptor of Kettle's open. The
descriptor sits in a slot the pane shares with the pump from before the pump
first runs. Closing the pane, on the teardown thread, and `kettle exec`, before
it signals the process tree, restart the stopped output from the master
(`tcflow(TCOON)`) and then close the descriptor; the pump, draining, takes the
output and the child's exit completes. Linux keeps unread output across the
last close, so it releases the descriptor at the first read as before, and a
child that closes its terminal still hangs the master up.
Linux waits on the master and a pidfd in one `poll`; macOS registers
master readability and `NOTE_EXIT` in one kqueue. Other Unix targets use a
bounded exponential `poll` plus non-reaping `waitid(WNOWAIT)` fallback. The
primary paths are event-driven, so a quiet long-running pane does not incur a
timer wake. In the windowed UI, pane reaping is similarly ordered: the event
drain latches the reader's exit event and applies `exit-action` before
`Mux::reap` may remove the pane. A direct `try_wait` in `reap` would consume the
status too early, while the upstream `ChildExit(status)` notification can
precede the final PTY drain; neither is a lifecycle boundary. Only the ordered
`Exit` event can drop the pane after preceding bytes have been parsed and
drained. They need not have been presented in a frame first. A held pane whose
status was not ready at that boundary is polled once per second until it is
collected; the grid remains visible, but no zombie is retained indefinitely.
Unix has no elapsed-time success fallback: it requires that orderly EOF, with a
five-second no-EOF bound that fails status 125. The pump retains its child
observer after startup and drains every readable master chunk until that bound,
so a `setsid()` descendant retaining the slave cannot park GUI exit policy or
the headless lifecycle forever. Direct-child exit is observed without reaping
through `waitid(WNOWAIT)`; the retained zombie remains a Linux identity anchor
until ordinary output/recording completion. ConPTY may retain its output handle
after the final repaint, so a bounded quiet interval starts an asynchronous
pseudoconsole close while the reader remains live, after a Job Object accounting
query proves that no same-console descendant remains able to write. Windows
still requires the resulting EOF and reader-channel disconnect before headless
success; a stuck close fails after five seconds. The windowed path independently
waits on a duplicated child-process handle only for interactive panes. The
single process edge is a semantic wake, independent of output generation and
window visibility; the event loop owns both deadlines instead of keeping the
observer thread asleep. It begins ConPTY close after five seconds and starts a
second five-second bound only after the close worker was created. A failed
worker start is an explicit retry state, never a false "close in progress" that
could apply Hold while the master remained live. If the lifecycle exits while
that close is still blocked, the
close worker—not `Terminal::drop`—publishes reader stop after
`ClosePseudoConsole` really returns. Reader status, source generation, and
pending work occupy one atomic state word, so the quiet check cannot combine
fields from different moments. A stdout command already accepted by the writer
remains non-idle until its OS-facing write returns. The final source-progress
sample is therefore taken behind an authoritative disconnect, when no new pump
read can race it. Linux process teardown uses the session created for the PTY
as its ownership boundary, and the `kettle exec` command line is also a child
subreaper: a descendant that left the session with `setsid()` is reparented to
it when its parent exits, and teardown kills and reaps every such adopted child
outside Kettle's own session until none remains, while a running command's
exited adoptees are reaped every 250 ms. Normal completion preserves live
escaped descendants and retains the bounded EOF wait for inherited PTY writers.
The direct child stays unreaped until final output acknowledgement, so a late
timeout, cancellation or delivery failure can still authenticate teardown.
Repeated teardown returns its cached result without signalling the child again;
unverified cleanup returns 125. Unix `kettle exec` maps SIGTERM and SIGINT to the same
bounded cancellation path as MCP (130 on verified teardown, otherwise 125).
Setup first resets an inherited ignored `SIGCHLD`, so the kernel never reaps an adopted child before the sweep
signals it, and a killed session member counts as exited only once its pidfd
reports that every thread has; when adoption cannot be set up, teardown is
reported unverified. Session membership survives reparenting and cannot be
joined by an unrelated process. Before any numeric group signal or session scan,
teardown stops the original leader through its pidfd and revalidates its PID plus
start time; that unreaped anchor prevents the kernel from recycling the
session/group ids. If the anchor cannot be proven, numeric targeting is refused.
Each discovered member is then opened and revalidated through its own pidfd, so
PID reuse cannot redirect a signal. Scanning all session members also covers
children created by non-leader threads and workers which closed their PTY
descriptor. The complete procfs
inspection has explicit time and process bounds and reports when it exhausts
them. SIGSTOP delivery is acknowledged through each retained identity before a
scan is called stable, so a still-running member cannot fork after the final
scan. If procfs or pidfds are unavailable, teardown says that the complete
session could not be proven, refuses unauthenticated numeric targeting, and
returns an unverified outcome that the exec lifecycle surfaces as status 125
rather than a successful timeout/cancellation. On
Windows, the vendored ConPTY backend
creates an opted-in headless command suspended, assigns a kill-on-close Job
Object, and resumes only after assignment succeeds; timeout containment exists
before arbitrary child code can create a descendant. The Job handle is shared
infallibly by cloned killers, Job termination errors are never normalized as an
already-exited direct process, and spawn rollback waits for the suspended child
to terminate before returning an assignment/resume error. Process completion is
determined by a zero-time handle wait before reading the exit status, because
the Win32 `STILL_ACTIVE` value is also a valid process exit code (259).
Its independent PTY writer arbiter gives the bounded 64-message terminal-reply
lane priority over forwarded stdin and incremental Unix VEOF injection. Reply
admission and the arbiter's final reply recheck plus one nonblocking VEOF
attempt share a short ordering gate. The producer holds it only for
`try_send`; the arbiter drops it before yielding or retrying. An admitted reply
therefore cannot be overtaken by an EOF attempt based on a stale empty-channel
observation, while PTY capacity can never extend the critical section. Reply
queue overflow and disconnect fail the command explicitly. The semantic-event
queue cannot: state events are latched, the newest kept, and a reply that finds
it full is dropped. The guarantee begins at
reply admission; a query generated after the kernel accepted a VEOF cannot
retroactively overtake that byte.
Unix permits exactly one live `PtyStdin` arbiter handle per terminal. Duplicated
PTY descriptors share one open-file description, so independently restoring
`O_NONBLOCK` from overlapping handles would let an older drop change a newer
handle's I/O mode. Lease setup rolls back on failure, successful drop restores
the captured flags before releasing the lease, and a restoration failure
latches the terminal closed to future stdin handles rather than treating the
still-nonblocking state as a new baseline.
Windows ConPTY also forwards piped input. Its caller-owned pipe writer alone is
put into `PIPE_NOWAIT` and advances in bounded 1 KiB steps; the synchronous
handle passed into `CreatePseudoConsole` is unchanged. Windows anonymous pipes
do not provide the Unix-style PTY EOF half-close used by canonical VEOF
planning, so an EOF-waiting child must use an explicit input delimiter or a
finite command timeout.
GUI development recording subscribes to the same fan-out used by normal redraw
and close drains, so consuming output for a recorder cannot steal it from Lua or
skip a pane's final bytes. The shared asciicast writer stops at a complete event
boundary before `record-max-bytes` (512 MiB by default). Managed directories use
private unique files, active file locks, and namespace-scoped retention bounded
by `record-max-files` / `record-max-directory-bytes` (50 files / 5 GiB by
default); explicit paths are locked before truncation. The three budgets are
process-wide and republished on config reload, because the writer is shared and
its call sites hold no `Config`.

Asciicast events and per-pane session-log chunks use the same bounded
persistence transport: 128 messages, a 4 MiB aggregate reservation, and 128 KiB
per item. Producers use only nonblocking admission. A full queue closes that
capture explicitly, drains writes already accepted, and publishes an overload
state to the CLI or GUI; worker-side write/flush failure publishes the parallel
I/O state. Saturation deliberately does not attempt an in-band marker: the full
queue cannot guarantee that marker admission, so pretending otherwise would
reintroduce a silent loss. The GUI instead displays `[REC INCOMPLETE]` plus a
desktop notification, the CLI writes an explicit incomplete-trace diagnostic,
and pane logging emits its own stop notification. The worker owns secure
recording/session-log open, timed flush, and file
destruction, so neither the GUI event loop, the exec lifecycle, nor the parser
can enter filesystem I/O. Complete cast records are buffered as a batch and a
short write is truncated back to its prior file boundary, preserving a valid
NDJSON prefix. `flush_deadline` compatibility now returns no caller wake because
the worker waits on that precise deadline itself.

Ordinary `kettle exec` completion starts recorder finalization and polls it from
normal lifecycle turns alongside stdout completion, retaining timeout and
cancellation checks. It joins only after the worker reports finished and marks
an over-bound finalization as I/O failure. An imposed stop performs only a
zero-duration completion probe, reports an unfinished trace as failed, and
detaches the worker; it never waits in a join.

The input worker is a separate per-pane boundary from the output pump/parser
pair. Ordinary user input messages are capped at 4 MiB + 64 B
(`MAX_USER_INPUT_MESSAGE_BYTES`), with a `MAX_QUEUED_USER_INPUT_BYTES`
aggregate budget (4 MiB + 64 KiB + 64 B) that keeps interactive headroom;
terminal pastes may be up to `paste-max-bytes` (64 MiB default, up to 256 MiB)
plus the bracketed-paste envelope, with paste bytes beyond one ordinary message
charged against `MAX_QUEUED_PASTE_EXCESS_BYTES` (up to 256 MiB + envelope
total). Separately, the app-wide queue buffering pastes behind an in-flight
clipboard image encode sizes to `max(paste-max-bytes, 64 MiB)` and reserves a
separate 16 MiB allowance for interactive keys so a full-size paste cannot
starve typing.
Protocol replies have a separate 2 MiB message/aggregate budget and a 64-reply
depth. A reply that exceeds the aggregate byte budget or queue depth is dropped
and logged once per run of drops, so a program that stops reading cannot turn
its query flood into the loss of the session. A single reply larger than 2 MiB
fails the input worker and closes the pane.
Broadcast fan-out returns the strongest result across its targets and scrolls
only panes that accepted the write. Paste fan-out builds at most one raw and
one bracketed immutable payload regardless of pane count.

## Search architecture

Search crosses core, UI, and renderer boundaries without materializing the
whole scrollback buffer:

- **`kettle-core` owns matching.** `CompiledSearch` enforces the 4096-byte
  UTF-8 input cap and compiles Rust regex syntax, retrying syntactically
  invalid expressions as escaped literal text. Valid expressions retain
  regex semantics; complexity-limit failures remain errors and do not fall
  back to literals. It then runs
  `regex-automata`'s meta engine over a bounded terminal-grid adapter. The meta
  engine retains Rust leftmost-first behavior and Unicode assertions such as
  word boundaries. Compilation admits at most 512 KiB of Thompson NFA, 256 KiB
  of one-pass state, a 256 KiB hybrid cache, and 40 KiB of DFA state. It uses
  `WhichCaptures::Implicit`, so only the implicit whole-match capture is built;
  subgroup captures are unnecessary because the UI consumes grid spans, not
  capture values. A syntactically valid expression that exceeds an engine
  ceiling is **Pattern too complex**, distinct from Invalid pattern. Public
  `SearchPoint`/`SearchSpan` coordinates use signed lines so historical rows
  (negative in the engine's coordinate system) are not discarded. Bounds,
  direction, wrap outcome, layout snapshots, scan tokens, and truncation are
  explicit values rather than sentinel integers. Materialization maps soft
  wraps, wide cells, combining marks, variation selectors, and ZWJ sequences
  back to grid spans. Regex matches that consume no bytes are suppressed in
  the engine's single leftmost-first pass; consequently, a nullable alternative
  that wins with an empty match can shadow a later consuming alternative at
  the same position.
  `search`/`search_with`, the whole-buffer call that tests and the fuzz
  harness use, runs the find bar's exact-count scan (`SearchCountScan`) to the
  end, so it returns the same `SearchSpan`s the find bar counts and stops
  where that count is limited.
- **`kettle-ui` owns interaction and scheduling.** Each `WindowState` has one
  search state and an in-memory per-pane query map. An open search bar follows
  focus and carries its query to the newly focused pane, where closing it
  stores that query; with the bar closed, each pane keeps its own remembered
  query. No search state is process-global. Navigation and visible highlights
  use separate `CompiledSearch` instances so alternating work slices cannot
  discard each other's saved offsets. Both receive the same scan token and
  reset on query, output, or layout changes. The exact-count scan has an
  independent scheduler deadline after the typing pause, even when nearby
  navigation has already found a match. Ordinals compare complete grid spans
  because combining marks can give distinct matches the same start cell.
  The Unicode editor moves, selects, and deletes by grapheme boundary. A scan
  token combines pane output generation, query revision, and terminal layout.
  Query changes and reflow restart work from a fresh viewport anchor. Plain PTY
  output preserves and advances an existing chunk cursor so a continuously
  writing process cannot starve deep-history search. Because rows can drift,
  only a non-navigation scan schedules fresh verification after 500 ms quiet.
  If output interrupts an explicit Previous/Next operation, its ordering cannot
  be reconstructed by the default-direction retry; it remains Results limited
  until the user explicitly retries navigation.
- **Work is hybrid and bounded.** Typing searches at most 1000 physical lines
  around the viewport immediately. When that finds nothing, a 500 ms idle
  deadline advances through nominal 1000-line history ranges; explicit
  Next/Previous starts the same resumable traversal immediately. Each
  event-loop turn holds the grid lock for about `SEARCH_TURN_BUDGET` (8 ms):
  the traversal runs bounded core work slices for three quarters of it and
  the exact count for the rest, each at least one slice per turn. Searching
  1,000,000 lines of 160 columns takes about 200 turns, against about 3,900
  at one slice per turn. The slices themselves cost about a microsecond per
  row, since they inspect every column, blank ones included. Nearby highlights cover the visible
  viewport plus 100 physical lines on each side.
  One synchronous regex invocation receives at most 64 KiB of UTF-8. One
  bounded core call has the same 64 KiB aggregate text ceiling plus limits of
  262,144 inspected terminal cells and 256 complete logical-line haystacks.
  Reaching an aggregate work ceiling returns an exact continuation at the first
  unscanned hard logical line; it never splits a complete logical line, never
  sets Results limited, and the UI resumes it with the next slice. The nearby
  phase and visible projection each run at most one such core work slice per
  turn, and the background traversal and exact count as many as fit their
  share of the turn's budget; visible projection yields to foreground
  navigation and resumes on the next turn.

  A single soft-wrapped logical haystack is separately capped at 256 physical
  rows, 64 KiB of UTF-8, and 262,144 inspected cells (including spacer/context
  inspection). Reaching one of those capacities inside the logical line is an
  accuracy barrier: exact matches wholly before it may still be painted, but
  traversal stops immediately, returns no continuation past uninspected cells,
  and reports **Results limited** instead of a definitive first, last, wrap, or
  miss. One projection retains at most 65,536 spans. Retained search memory is
  therefore independent of total history size.
- **`kettle-render` owns layout and drawing.** One responsive bottom lane uses
  one row on wide windows and as many additional rows as needed on narrow
  windows, so every control remains present without painting over pane cells,
  or the status bar. Highlight
  projection consumes sorted signed spans in a single pass with the visible
  cells (`O(cells + spans)`). The active result uses the theme search colors;
  nearby results use the normal selection treatment. The bar intentionally
  renders statuses such as Searching, Match, Wrapped, Start, End, No match,
  Invalid pattern, Pattern too complex, Query too long, and Results limited
  rather than an eagerly computed global count.

Opening captures a viewport-relative anchor. Closing preserves the selected
match at the same screen row (or restores the pre-open offset when there was no
selection), which prevents the bar's reserved rows from making content jump.
Wrap, case mode (Smart/Match/Ignore), and invert are persisted through the same
config transaction as Settings. All editor and navigation input is handled
before pane encoding, so it is not forwarded to tmux, AstroNvim, Codex CLI,
Claude Code CLI, or other programs in the PTY. Native keyboard, IME,
accessibility, and renderer behavior still requires platform-specific evidence.

## Extended terminal colours

OSC 4 palette indices remain 0 through 255. Its indices 256 through 260 and
OSC 5 indices 0 through 4 alias five separate internal slots (269 through 273)
for bold, underline, blink, reverse and italic colours. Dynamic foreground,
background and cursor remain slots 256 through 258; internal dim slots are
unchanged. OSC 105 resets only special colours. Queries preserve their original
OSC prefix, index and BEL/ST terminator.

OSC 6 and 106 select the five attribute colour modes and mode 5, which permits
attribute colours to override explicit ANSI colours. All start disabled. These
OSC resources persist through RIS and DECSTR, like existing OSC colour values.
Rendering applies blink, bold, underline, then italic foreground precedence;
reverse selects the background before SGR inversion. Bold and italic colour
modes suppress their corresponding font style. Stored cell attributes remain
unchanged, and the default-off path preserves existing rendering.

The standard-library parser accepts X colour-space names `rgbi`, `CIEXYZ`,
`CIExyY`, `CIEuvY`, `CIELab`, `CIELuv` and `TekHVC`, in addition to existing
`rgb:` and hash forms. Conversion uses a fixed D65 white point, the sRGB matrix
and transfer function, rounding to 8-bit channels after channel clipping.
It does not consult an X server display profile or implement its gamut mapping.
Lab/Luv chromatic components follow Xcms's normalization by 100; Lab uses the
continuous CIE inverse below L*=8 rather than the historical Xlib low-light
formula. TekHVC uses its red reference and 7.50725 chroma scale. The xyY/uvY zero-luminance and Luv/HVC zero-lightness cases
map to black; undefined nonzero-luminance chromaticity is rejected.

Each floating component is at most 48 ASCII bytes with absolute value at most
one million; only finite decimal/exponent values are accepted. RGB intensities
and CIExyY/CIEuvY luminance are bounded to 0..1, lightness to 0..100, and xy
chromaticity to the physical triangle. CIEXYZ accepts nonnegative components
up to one million before conversion and channel clipping. Invalid
specifications leave the previous colour unchanged.
The no-std parser retains its existing integer RGB syntax.


### Screen reverse video

DEC private mode 5 reverses default foreground/background and ANSI pairs 0/7
and 8/15. Other palette entries and explicit RGB colours retain their values.
The colour table carries this display mapping in its existing mode byte;
terminal cell attributes and the `u32` input-mode contract stay unchanged.
OSC sets, queries and resets address displayed slots, including updates made
while reverse video is active. The renderer resolves mapped defaults for pane
backgrounds, both text paths, cursor overlays and inactive-pane dimming.
A theme cursor matching the original foreground follows it to the original
background. Explicit OSC 12 cursor colours retain their set/query round trip,
including a value equal to the normal foreground.

DECRQM and private-mode save/restore recognize mode 5. DECSTR preserves it, as
XTerm does; RIS restores normal video while retaining the other OSC resources.
Mode changes fully damage the terminal without reinterpreting stored text,
protection, grapheme payloads or retained images.

## Transcript control stripping

`kettle-vt::control` owns the allocation-free streaming control kernel and
`kettle_vt::AnsiStripper`. Exec (including MCP `kettle_run`) and session logs
use that one stripper; their former public paths re-export it. `ControlParser`
classifies each byte as text or a typed control event (start, continuation,
end, cancellation, or bounded recovery), including executed C0 controls.
It handles ESC intermediates, CSI, OSC, DCS/SOS/PM/APC, ground-position C1
introducers, and unshielded ST. UTF-8 continuations cannot dispatch controls
in any state and follow their lead's output disposition across recovery.
The 64 KiB budget counts every byte after ESC, including its follower and
UTF-8 continuations; a C1 introducer counts as the equivalent ESC follower.
The overflowing byte is dropped, and a fresh ESC resets the budget. Text runs
are appended directly to the caller's buffer without an intermediate copy.

The extractor and private-output filter retain their existing bulk scanners.
They deliberately differ from transcript stripping: C1 introducers pass
through, high bytes keep an escape prefix pending, malformed non-ST escapes
remain inside private completions, and private recovery begins after the
whole bulk run that crosses its cap. That last rule depends on feed boundaries.
Sharing their transitions still requires policy hooks for bulk admission,
privacy, and recovery, with exact emitted-chunk differential coverage.
Test-only probes in `kettle-vt/src/control/tests.rs` pin each of those
differences, so a later port has to change them on purpose.
