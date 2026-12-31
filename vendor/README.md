# Vendored Rust dependencies

Kettle normally consumes Rust dependencies from crates.io. A crate is copied
here only when a released dependency has a correctness defect on Kettle's
supported path and no fixed upstream release is available.

The patched packages remain outside the product workspace, but
`vendor/Cargo.toml` groups them, except `cosmic-text`, `wgpu-hal` and `zbus`,
into a validation-only workspace.
`vendor/Cargo.lock` is committed so direct package tests never resolve a fresh
dependency graph; package-local `Cargo.lock` files and `target/` directories
remain generated noise and must not be committed. Run `just vendor-check`.
CI tests parser patches on Linux and the clipboard and PTY patches on Linux,
macOS and Windows. The upstream desktop clipboard test
requires a clipboard manager to retain data after its owner exits; bare Xvfb
does not supply one. Dependabot
excludes this validation workspace and reads patched
crate manifests only as resolution support files. Updating vendored manifests
or this lock requires a reviewed vendor-source update that revalidates provenance
and local patches.

Each section also records where its local changes stand upstream, and on what
date. Recheck that before upgrading a crate or dropping a patch.

## `alacritty_terminal-0.26.0`

- Source: crates.io `alacritty_terminal` 0.26.0.
- Upstream revision recorded in the crate's `.cargo_vcs_info.json`.
- License: Apache-2.0; upstream license and README are retained. The
  README's four relative links are rewritten as absolute links to upstream's
  `v0.16.1` tag so that they resolve here. That tag ships
  `alacritty_terminal` 0.25.1; 0.26.0 shipped with `v0.17.0`.
- Local changes: selection copying exposes a padding policy based on printed
  (`DRAWN`) cells, retaining typed spaces for both stream and block selections.
  The original engine extraction API retains its behavior. Host cursor-default
  edits apply live while no-op reloads preserve application cursor styles.

- Local changes: a read-only `primary_grid` accessor lets bounded session
  content snapshots read primary text/history while the alternate screen is
  active, without switching screens or mutating selection/cursor state.
  Keyboard-mode stack overflow evicts the oldest keyboard mode,
  not an unrelated title-stack entry; active keyboard flags are tracked per
  screen so direct flag changes are queryable, survive screen switches, and
  remain synchronized with the active stack entry. The grid also exposes a
  monotonic `history_origin` which advances when bounded scrollback evicts or
  explicitly purges rows; Kettle uses it to keep OSC 133 prompt anchors from
  aliasing unrelated rows after the history buffer wraps. For screen readers,
  the parser tracks wraps of a submitted command, erased or discarded
  rows and unfinished rows moved into history by a viewport clear. It maps
  recent line starts across resizes and releases the saved prefixes on both
  screens when accessibility turns off. When a wide glyph moves to the next
  row on resize, the cursor follows it past the padding cell. When the top
  row holds the cursor and fits on the last line of scrollback, `grow_columns`
  joins them without inserting a blank row. After a scroll, the terminal
  also removes a selection whose complete range has left retained
  history, while preserving selections that merely moved into still-retained
  scrollback. DEC private modes 47, 1047, and 1049 now preserve/clear the
  alternate screen at their correct boundary and retain 1049 cursor
  save/restore semantics. An engine-owned, ordered 256-event graphics journal
  reports committed screen lifecycle and scroll-region mutations, coalesces
  compatible adjacent scrolls without losing the full monotonic screen delta,
  and exposes sticky overflow plus the current active screen for fail-safe
  resynchronization. An independent copy of this bounded journal lets output
  triggers move consumed spans with rows without draining graphics events.
  `Term::scroll_region` exposes the vertical margins so image placement
  can reserve rows without scrolling past the top of the region.
  The Windows ConPTY backend also no longer probes a bare
  `conpty.dll`. A bare name searches the application directory, the working
  directory, and `PATH`, which is a DLL preloading vector for a terminal
  launched inside an untrusted project; the same probe was removed from
  `portable-pty` for the same reason. Kettle does not use this backend — panes
  come from `portable-pty` — but `tty` still compiles into the binary, and a
  known preload pattern should not ship even unreferenced. Scrolling a region
  rotates its rows in one slice move while they sit contiguously in the ring
  buffer. Upstream swaps them one at a time, one wrapped index per row in the
  region for every line scrolled. The terminal answers the queries programs
  probe it with: XTVERSION with the `Config::xtversion` name (unanswered when
  unset), DECXCPR (`CSI ? 6 n`), DECRQSS for SGR, DECSTBM and DECSCUSR (an
  unknown setting is answered as invalid and never echoed), XTGETTCAP for a
  fixed set of truecolor, underline, cursor-shape and palette capabilities
  (each name answered separately, in one write, and echoed only as validated
  hex, at most 32 per request), and DECRQM for modes 47 and 1047. DSR and
  DECXCPR count the row from the top margin under origin mode, as xterm
  does, never below row 1; upstream reported the absolute row.
  `Term::set_color_scheme` and `Config::color_scheme_dark` give the light or
  dark scheme that `CSI ? 996 n` answers and DEC mode 2031 reports on every
  colour change the caller signals, dark to dark included; DECSTR and RIS
  turn mode 2031 off.
  DECSCA stores character protection independently of SGR; SPA/EPA select
  ISO protection. DEC selective erase respects protected cells, and ISO
  protection also applies to ordinary EL, ED and ECH for xterm compatibility.
  Protected blanks survive reflow trimming; clearing half of an overwritten
  wide glyph also removes that half's protection. RIS and DECSTR reset the
  current protection state, and cursor save/restore retains the attribute.
  Erase-to-right includes the last cell while autowrap is pending.
  DECCRA, DECFRA, DECERA and DECSERA operate on clipped, origin-relative text
  rectangles without moving the cursor or adding history. DECCARA/DECRARA
  change rendition over DECSACE stream or rectangle extents, tracking printed
  blanks separately from undrawn cells. SGR blink is retained for protocol
  round trips while text rendering stays steady. XTSAVE/XTRESTORE retain a
  finite set of implemented private modes; MoreFix is explicitly negotiated.
  ANSI keyboard lock and send/receive modes expose separate state without
  widening the public terminal mode flags. KAM resets on RIS and DECSTR; SRM
  defaults to no local echo, resets on RIS and survives DECSTR. Physical DEC
  keyboard status is refused rather than inventing hardware metadata.
  Fixed-mode and absent-device reports describe the actual emulation. Copying snapshots
  complete cells before mutation, including overlapping areas; wide-glyph
  boundaries remain paired. Selective rectangular erase preserves visual
  attributes and honors DEC protection, while ignoring ISO protection.
  Page parameters clamp to the one active page; levels below four ignore
  these controls. Retained image placements are not copied or relocated.
  DECIC/DECDC and DECBI/DECFI reuse bounded horizontal edits across the
  scrolling region, with stable cursor/history state and wide-cell pairing.
  Reverse-wrap modes 45 and 1045 require autowrap and distinguish recorded
  continuations from circular region wrapping. A separate partial-wrap flag
  follows margin changes without creating full-row joins; rectangle copies
  retain destination annotations and do not transplant source annotations.
  Internal flags widen to 32 bits without changing legacy values or the
  24-byte cell cap. RIS and DECSTR reset the reverse-wrap modes.
  DEC mode 69 and DECSLRM define left/right margins for origin-relative
  cursor movement, wrapping, horizontal editing and rectangular vertical
  scrolling. Partial-width scrolls leave history and neighboring columns
  intact, except for clearing a wide glyph straddling a margin as a unit.
  Scroll events retain active horizontal bounds even at full width; images wholly inside the
  rectangle scroll, while placements crossing a margin stay stationary.
  DECSTR, RIS, DECALN, DECCOLM and resizing restore full-width margins.
  DECRQSS reports the current horizontal margins.
  SGR 53/55 set and clear an independent overline flag, retained on blank
  cells and reported by DECRQSS. The engine exposes its pinned Unicode
  Emoji_Presentation classifier so rendering and cell widths share a table.
  DECNKM (66) aliases the existing keypad state, including mode reports and
  save/restore. DECBKM (67) exposes negotiated Backarrow state to key encoders;
  its bounded save/restore snapshot retains both the mode value and negotiation
  flag, including an untouched startup state. MoreFix retains its optional
  negotiation state in the same cache. RIS and DECSTR clear the saved snapshots
  and Backarrow negotiation. VT level 5 DECNCSM (95) preserves
  text, selections and graphics across DECCOLM. Otherwise DECCOLM clears
  visible selections and emits the retained-graphics erase event. Its margin
  reset homes the cursor even in a one-row pane; it never resizes the window.
  Seven-bit DECSCL selections perform RIS and restrict margins to VT level
  4 or above; mode queries are unavailable below level 3. Unsupported levels
  and eight-bit C1 reply encodings are ignored without resetting state.
  `Term::set_options_preserving_history` changes the scrollback limit on a
  resize without evicting rows: a smaller limit, such as the line cap a wider
  pane's `scrollback-bytes` budget allows, applies when output next scrolls
  into history, so widening keeps old rows but never grows past the budget.
  Each cell keeps at most 30 combining marks, `MAX_ZEROWIDTH_PER_CELL`, and
  drops the rest. 30 is the Stream-Safe Text Format's limit on a run of
  non-starters. Upstream stores every mark, so a program that prints one base
  character and then marks without end grows a single cell without bound, and
  the per-pane `scrollback-bytes` budget, which estimates from
  `size_of::<Cell>()`, never sees it. The terminal tracks xterm's
  modifyOtherKeys. `CSI > 4 ; Pv m` selects level 0, 1 or 2, `CSI ? 4 m` is
  answered with the level in effect as `CSI > 4 ; Pv m`, and any set, restore,
  disable or query counts as negotiation. Upstream's `Term` ignores both
  sequences, so a query gets no reply. `Config::unnegotiated_modified_enter`,
  on by default, sets `TermMode::UNNEGOTIATED_MODIFIED_ENTER`. The flag tells
  an embedder's key encoder that it may send its own modified-Enter sequence
  while nothing has negotiated; the crate itself sends nothing for it. A config
  change updates only that flag, never the level a program chose. Kettle
  does not rely on the engine's copy: before each keystroke is encoded,
  `Pane::effective_key_mode` in `kettle-ui` overwrites the flag from the
  `modify-other-keys` setting, and the encoder takes only the level and the
  negotiation from the engine.
  DECSTR (`CSI ! p`) is a soft reset. Besides turning mode 2031 off, it drops
  modifyOtherKeys back to level zero, clears the negotiation, restores the
  fallback flag from the config, and resets the scrolling region. It leaves
  the screen, the scrollback, the title and the cursor's position alone.
  It also resets SGR, origin and insert modes, the cursor-key and keypad
  modes, the character sets and the saved cursor, and restores autowrap and
  cursor visibility. RIS restores the same modifyOtherKeys state and fallback flag.
  `ShellUser::from_env` in `tty/unix.rs` carries a scoped
  `#[allow(clippy::question_mark)]`. From Rust 1.97 that lint flags the
  function's three `match pw` fallbacks and suggests `pw?`, which does not
  compile there because all three share one `pw`. Drop the allow if a later
  upstream release rewrites the function.
  Narrowing the grid (`Grid::shrink_columns`) takes the rows that wrapping
  adds from blank rows below the cursor before it pushes the top of the
  screen into history, and moves the cursor down with the content. Upstream
  keeps the cursor's row fixed, so splitting a pane scrolled its visible lines
  away while the rows under the prompt stayed empty. Two `grid/tests.rs`
  cases cover wrapping above and below the cursor.
  `Grid::resize_pulling_history` grows the screen taking at most a given
  number of rows back from history; the rest are blank lines added below the
  screen, which keeps its lines, cursor, display offset and row identifiers
  in place. `Term::resize_pulling_history` applies the limit to the primary
  screen, active or not. `resize` passes no limit, as upstream. Kettle's
  search bar reserves rows under the grid, and shrinking with the cursor
  above the new bottom drops blank lines without touching history, so
  closing the bar must not take history rows back over the screen. Upstream
  has no such option. Two `grid/tests.rs` cases cover a limit below the rows
  added and a full history.
  DCH (`CSI Ps P`) deletes at most the cells from the cursor to the end of
  the line. Upstream clamps the count to the line width instead, so a count
  past the end of the line also cleared cells before the cursor.
  `Grid::scroll_display` adds a signed delta with saturation, so a wheel
  delta near `i32::MAX` stops at the top of history instead of overflowing.
  Five more engine fixes from the same review:
  - Scrolling a region below the top adds no history, so it no longer moves
    a scrolled-back viewport. Upstream moved it anyway, past the history
    there was, and the next render indexed outside the grid.
  - Copying a row that ends in the spacer of a wide character wrapped to the
    next row takes that character, with its combining marks, from the next
    row. Upstream read the previous row.
  - Erasing half of a wide character (ECH, EL, ED) erases both halves, so
    no orphaned spacer is left to swallow the next character typed.
  - CHA changes only the column, and CUU, CUD, CNL and CPL move from the
    cursor's own row. Upstream sent all of them through CUP, which adds the
    top margin again under origin mode.
  - ED 1 with the cursor on the second row clears the first row too.
  - ED 2 on a screen with no content and no history moves nothing into
    history. Upstream's backward scan stopped on the top row instead of
    above it and pushed that empty row, so a shell's startup `clear`
    followed by a taller window pulled a blank line back above the prompt.
    `grid/tests.rs` covers an empty screen, content, and existing history.
  - `term::Config::grapheme_clustering` seeds DEC mode 2027 for a new
    terminal and is the state RIS and DECSTR restore. Upstream has no such
    option. A later `set_options` keeps each terminal's own seed, so a
    host reload changes only terminals created afterwards.

  Upstream `master` still had all seven of these bugs on 2026-10-16.
  Two more from the 5.7.0 audit, not yet checked against upstream:
  - Growing the grid keeps `history_origin` when the synthetic padding it
    scrolls in is not history.
  - The terminfo capability values the terminal reports for XTGETTCAP carry
    a real ESC byte where they start with one, so a decoded `Smulx` enables
    undercurl.

  Five more from an esctest2 run on 5.7.0 (2026-10-30), each matching
  xterm's `CursorUp`, `CursorDown`, `CursorSave`, DECALN and mode 1048 code:
  - CUU, CUD, CPL and CNL stop at the scroll margin whenever the cursor
    starts inside the region, with or without origin mode. From above the
    region CUU reaches the top line and CUD stops at the bottom margin; from
    below it, the reverse. Upstream ignores the margins entirely, and 5.7.0
    applied them only under origin mode.
  - DECSC and SCOSC (`ESC 7`, `CSI s`) save DECOM with the cursor
    (`Grid::saved_origin_mode`), and DECRC and SCORC restore it, keeping a
    restored origin-mode row inside the current margins. Mode 1049 saves
    DECOM with the cursor on entry and restores it on exit. Upstream saved
    the cursor alone, so DECRC left origin mode as it found it.
  - DECSTBM clips a bottom margin past the screen to its last line before it
    checks the region, and refuses one that is then empty, as xterm does.
    Upstream clipped afterwards and could store an empty region.
  - DECALN (`ESC # 8`) resets the margins and homes the cursor before it
    fills the screen. Upstream only filled it.
  - LF, VT and FF honour LNM (mode 20) through `Handler::newline`; see the
    `vte-0.15.0` section. Upstream accepted the mode but never applied it.
  - Private mode 1048 saves the cursor as DECSC does when set and restores
    it as DECRC does when reset, sharing their saved state. Upstream ignored
    the mode.

  No row of a one-column grid has room for a wide character. Printing one
  writes a blank in the current attributes in its cell, as Ghostty does, and
  the cursor moves on as after a narrow character; a cluster that a selector
  would widen keeps its narrow cell. Narrowing the grid to one column blanks
  each wide character the same way and drops its spacer. Upstream writes the
  spacer one column past the end of the row and panics, and its reflow moves
  the character to the next row, meets it again there, and adds rows until
  memory runs out. Alacritty itself never sizes a terminal below
  `MIN_COLUMNS` (2). Upstream `master` at `791efff6` (2026-11-18) still has
  both bugs. `grid/tests.rs` and `term/mod.rs` cover them, and the
  compact-history fuzz now includes one-column grids.
- Kettle's DEC mode 2027 (on by default in Kettle) stores bounded Unicode 18 extended graphemes
  with their leading cell and recorded width. Its streaming boundary context
  is independent of retained scalars; official property inputs, 853 boundary
  vectors, hashes and the Unicode-3.0 license are retained under
  `alacritty_terminal-0.26.0/tests/unicode18/`. Reproduce the tables with
  `python3 scripts/generate-grapheme-tables.py --check`. Four upstream comment
  lines have trailing ASCII spaces removed; `sources.json` records both download
  and stored hashes for those files. Property records and all test vectors are
  unchanged. The exact
  `unicode-width = "=0.2.3"` constraint aligns product, vendor-validation
  and fuzz width data at Unicode 18. These are local additions to the pinned package.
  - Cluster widths share a pure calculator and bounded streaming accumulator:
    Mc spacing marks except the generated Virama/Invisible_Stacker intersection,
    Indic conjuncts and positive-width joined scalars reserve up to two cells.
    Final viramas add no column, without changing InCb segmentation. Adjacent
    VS16 widens a contributing registered variation base, while adjacent VS15 narrows a contributing two-cell variation base.
    A second capped total preserves preceding contributions (including Prepend
    number signs) when VS15 narrows a base after width saturation. Intervening
    scalars clear selector eligibility even beyond the retained-text cap, and
    unattached skin-tone modifiers start their own two-cell clusters. Emoji
    ZWJ sequences and regional pairs retain their width rules. In mode 2027,
    GCB=Prepend, A8FA and the Khmer 17A4/17D8 singletons contribute one cell;
    the cluster cap stays two and scalar mode is unchanged. Width contribution
    is separate from shaping-base eligibility. `grapheme_shaping_base_offset`
    admits A8FA for stored GRAPHEME cells' prefix/cursor anchors, while the
    existing `grapheme_base_offset` keeps scalar-width selection for raw text
    and emoji classification. This follows stored metadata, not the current
    mode bit. Before the first shaping base,
    bounded retention reserves three slots for that base and two later
    presentation scalars, keeping the first base out of tail replacement.
    Late widening/shrinking reuses cell flags and spacers, respects autowrap,
    insertion and DECSLRM, and never fabricates VS16 for script text.
  - `scripts/generate-grapheme-tables.py` additionally generates joining Mc
    ranges from General_Category in the pinned GraphemeBreakProperty comments,
    their Virama/Invisible_Stacker intersection from the licensed, pinned
    Unicode 18 `IndicSyllabicCategory.txt`, Emoji_Modifier_Base from
    `emoji-data.txt`, and variation bases from
    `tests/unicode18/emoji-variation-bases.txt`. The latter is a compact offline
    extraction of all 371 bases of Unicode 18 `emoji-variation-sequences.txt`,
    using the locally cached `unicode-width` 0.2.3 generated
    `src/gen/tables.rs::EMOJI_PRESENTATION_LEAVES`; `sources.json` records the
    extraction and source hash. Regeneration uses only checked-in data.
  - Printable ASCII that begins its own cluster (anything but a Prepend
    before it) takes a shortcut that sets the state, width and anchor the full
    path would, without the property tables; a test checks the two agree for
    every printable ASCII scalar after a range of preceding text. Boundary
    and width state are committed after the base write, preserving a following
    accent when insertion or bottom-margin autowrap clears the prior context.
    Expected-cell parser regressions cover both cases. Printing a cluster no
    longer clones its retained scalars.
  - `Term::input_ascii` writes a run of printable ASCII straight into the
    cursor's row up to the right edge, leaving the cells, cursor and grapheme
    state the per-character path would. A pending wrap, insert mode, a
    non-ASCII charset, a wide cell in the way or a Prepend before the run
    sends the next character down the per-character path. When writing into
    an unoccupied clean tail (`column >= row.occ`) without cell extras, it
    skips per-cell wide scans and `extra` clones. A differential
    test compares the two over random escapes, margins, wide and combining
    text, with and without clustering.
  - Sinhala al-lakuna + ZWJ + consonant continuations are a terminal tailoring
    alongside unattached-modifier boundaries. The pinned Unicode 18 InCB table
    does not classify Sinhala consonants as Consonant; the raw UAX state and
    its 853-vector test remain unchanged.
- Local changes: a restore clear guard (`term/restore_clear_guard.rs`). This
  one is a Kettle-only feature, not an upstream correctness fix, and is inert
  until an embedder arms it: unarmed, each hook is one `Option` test and every
  path behaves as upstream. Kettle arms it, off Windows, after parsing restored
  session rows into a fresh terminal, at the cursor row below them. The first
  ED 2 on the primary screen from the home position then erases only from
  that row down and leaves the cursor there, so a shell's startup `clear` in
  any byte order (`H 2J`, `3J H 2J`, `H 2J 3J`) keeps the restored rows in
  view. ED 3 is honoured and never touches the guard. Any other erase (ED
  0/1, ED 2 away from home, ISO or DEC selective erase), a primary-screen
  scroll, entering the alternate screen, RIS, DECALN, DECCOLM, a disarm from
  the embedder, or a user-input flag the embedder sets disarms it. A resize
  re-anchors to the cursor row while no output has been parsed (the embedder
  reports output through `note_restore_clear_guard_output`) and disarms
  otherwise. The anchor is a stable row identity stamped with the grid
  geometry, so a reflow that bypasses `Term::resize` falls back to the
  upstream clear. `term/restore_clear_guard_tests.rs` tests it directly.
  Upstream has no equivalent; there is nothing to track there.
- Local changes: scrollback history rows are compact (`grid/row.rs`). Upstream
  keeps every history row at the full width of the screen, so 10,000 lines of
  `seq` output in a 190-column pane held about 43 MiB of blank cells. A row
  that scrolls into history now stores its cells up to the run of
  `Cell::default()` cells that ends it, and one of them stands for the run.
  Only cells equal to the default are dropped, so blanks with a background,
  an attribute, a hyperlink or combining marks stay. The full-width buffer
  goes to the row the scroll clears, and that row's old allocation joins up
  to 32 spares on the grid; the next history row is stored in the newest
  spare near its size, so scrolling through a full history seldom allocates
  or frees, whatever the line lengths. `GridCell` gains two provided
  methods, `take_cells` and `clear_cells`, which move, refill and drop cells
  one at a time; `Cell` instead copies a run and one default cell, and
  empties a run without visiting drops when no cell in it has extra storage.
  `Row` itself has no unsafe code for this, so a `GridCell` that gets them
  wrong gives wrong cells or a panic, never unsound memory. Reads by column
  and `&Row` iteration see every column; mutable access, `Row::reset`,
  `Row::grow` and `Row::shrink` act on the full width; `Grid::resize` gives
  rows it brings on screen their full width and compacts history again.
  Rows serialize their cells at full width, and a row read back or built
  with `Row::from_vec` counts every cell as occupied, since an `occ` from
  elsewhere may break the invariant compaction trusts. Rows on screen are never compact unless a caller
  assigns a history row there, so slicing one still works; whole or
  open-ended slices of a compact row are refused in debug builds. `Row`
  grows by one word, and `Storage::swap` copies five. Two upstream gaps in
  the `occ` invariant are closed: `Row::grow` after a coloured reset and
  `Row::append` onto a row with unoccupied cells. `grid/compact_tests.rs`
  compares compacting and full-width terminals under random output,
  controls and resizes. A grid with a cold store (below) compacts the rows
  of its hot ring the same way, and the store encodes them from that form.
  Upstream
  `master` at `791efff6` (2026-11-18) still stores full rows.
- Local changes: a growing history reserves rows geometrically
  (`Storage::initialize_history`). Upstream's `Storage::initialize` reserves
  1,000 rows at a time and rotates the whole ring before each reservation,
  so filling a history of N rows moved O(N²/1000) rows: about 6 s for
  1,000,000 lines, in the parser under the terminal lock. History growth now
  reserves an eighth of the buffer (at least 1,000 rows, never past the
  scrollback limit plus the screen), which rotates the ring O(log N) times;
  the spare rows are compact placeholders. `grid/storage.rs` counts the
  reservations for 200,000 rows and `grid/tests.rs` checks the rows' order.
  Not yet checked against upstream `master`.
- Local changes: OSC 8 links are bounded. 0.26.0 keeps any address the
  parser passes (Kettle's extractor allows 16 MiB) on every cell's link, and
  nothing counts it: 10,000 lines with 64 KiB addresses held 636 MiB at the
  default history. `Term::set_hyperlink` now stores links through a per-term
  `HyperlinkBudget`. An address over `MAX_HYPERLINK_URI_BYTES` (4,096) becomes
  the shared, empty `Hyperlink::refused` link rather than a truncated one, an
  `id` over `MAX_HYPERLINK_ID_BYTES` (256) is replaced by a generated one, and
  a link that would take the term's links past `Config::hyperlink_bytes`
  (default 64 MB, `0` for none) is refused too. Each kept link is charged its
  address, id and `HYPERLINK_OVERHEAD_BYTES` until its last holder drops it.
  `Row::recycle` now empties a row's old buffer as it joins the spares
  instead of when it is reused, so a row that leaves the history frees its
  links then. `term/hyperlink_tests.rs` covers the caps and the budget. Not
  yet checked against upstream `master`.
- Local changes: a semantic (double-click) selection is resolved once per
  grid change. Upstream re-resolves it on every `Selection::to_range`, which
  renderers call every frame, and a double-click on an unmatched bracket
  walks the whole grid: 655 ms per frame at 1,000,000 lines. `Grid::revision`
  changes with every mutable access to a row or cell, scroll, resize, reset
  and history change (a clone starts its own range, so grids never share
  one), and `Selection` keeps its resolved range with that revision and its
  ends. A change of semantic escape characters marks the grid changed. The
  bracket and word walks of that resolution inspect at most
  `MAX_SEMANTIC_EXPANSION_CELLS` (2^18) cells each; a farther partner counts
  as unmatched. Vi motions and the public search functions stay unbounded.
  `selection.rs` tests count the walks and the bounds. Not yet checked
  against upstream `master`.
- Local changes: rows are read through calls that do not depend on how the
  grid stores them (`grid/rows.rs`), so that a history kept in another form
  needs to answer only these. `Grid::with_row`, `Grid::visit_rows` and
  `Grid::visit_rows_rev` lend a row, or a range of rows in order, to a
  closure for the length of the call; `Grid::visit_cells_after` and
  `Grid::visit_cells_before` visit the cells `GridIterator` gives on either
  side of a point. `Grid::row_end` reads a row's last-column wrap and
  leading-spacer flags, and `Grid::row_ends` walks them either way.
  `Grid::row_occupied` gives a row's written end, through its last cell
  that is not `GridCell::is_empty`, looking only at the cells before `occ`
  when the last one is empty; `Grid::row_is_clear` is `Row::is_clear`.
  Copying (`selection_to_string`, `bounds_to_string`), regex search and
  `RegexIter`, bracket, semantic, inline and line searches,
  `Term::expand_wide` and the vi motions read history only through them. A
  copied line that ends in a leading spacer takes the wide character from
  the next row in the same visit. `term/reader_tests.rs` compares each reader
  with the direct row readers in `term/search/legacy.rs` on random output with
  wide characters at the edge, soft and partial wraps, DECSCA and ISO
  protection, combining marks, grapheme clusters and OSC 8 links.
  `grid/rows_tests.rs` compares the new calls with direct reads. The ignored
  `reader_timings` test times both versions over 100,000 lines. Each new one
  is within noise or faster. In both versions, vi `Last` and `FirstOccupied`
  stop following wraps at the bottom row, and `Middle` stays on the top row
  of history when the viewport is one line tall and scrolled to the top.
  A regex walk whose end is a wide character that starts a row after a
  leading spacer still skips past it and, if no match follows, circles the
  buffer for good. `search_next` and `RegexIter` can circle the same way.
  Kettle does not call the engine's regex search.

  Upstream has no such calls. Not checked against upstream `master`.
- Local changes: a compact store for cold scrollback lines
  (`grid/cold/`), which the grid keeps its old history in (next entry); Kettle's
  [compact scrollback design](../docs/design/scrollback-compaction.md)
  (sections 5.2, 5.3 and 5.10) specifies it. `codec.rs` writes and reads
  format 2: blocks of records whose text, layout and attribute frames are
  LZ4-compressed when that saves space, counting each closed record once in
  the open block, capping decoded attribute-table entries at `MAX_BLOCK_CELLS`
  (and the builder's attribute-and-link frame at `Caps::block_attr.min(HARD_ATTR)`),
  and carrying a link table that holds the cells' own `Hyperlink` allocations, so
  decoding shares them and the OSC 8 budget charges each once. Every cell
  round-trips exactly (up to the 30 combining marks a cell can hold). The decoder treats blocks as untrusted:
  it checks every varint, length, kind, table index and UTF-8 boundary,
  fails closed, never panics, and allocates at most the declared frame
  sizes (each at most 16 MiB), per-record metadata and 2^19 cells; the
  builder seals blocks below those bounds whatever caps it is given.
  `shape.rs` reads a line's shape from its layout records alone, with wide
  characters and leading spacers as runs and 64-bit line positions, and
  walks its row starts at any width by arithmetic per run. A cold part
  that ends with a leading spacer lists the wide cell after it. `rewrap.rs`
  rewraps a regular line lazily as the grid's reflow would (`next`, `step`,
  `trim_front`, and `materialize`, one row at a time). A widening finds the
  printed leading spacers it keeps from the line's runs too, so its work
  follows the spacers kept, not those that go. It steps the open
  newest line's cold rows and returns what the grid's loop carries into
  the first hot row (`step_open`, `Carry`): buffered cells, the row being
  filled, or a lone leading spacer. It sums the display-offset change of
  the rows below the anchor from a few walks over runs (`offset_delta`), with
  no per-row list. `reference.rs` ports the grid's reflow loop for history
  rows, for the irregular lines that rule cannot take, and returns the
  loop's carry for a run that reaches the open line (`reflow_ref_open`).
  `Hyperlink::allocation`
  (crate-private) tells links apart by allocation. The `fuzzing` feature
  exports `grid::cold::fuzzing::{codec, decode}` for the `cold_codec` and
  `cold_decode` fuzz targets. `grid/cold/tests.rs` checks round trips,
  layout fields and regularity flags against scans of the cells, and the
  rewrap against the reference loop and the reference loop against
  `Grid::resize` (rows and view offset) on random regular lines and width
  sequences of 2 to 200 columns, edge-case line shapes, the cases the
  differential model found, and a line past `u32::MAX` cells. Open lines
  are checked against the reference loop. They are also checked against
  `Grid::resize` (rows, cursor and view) over resize sequences, through a
  port of the grid's column reflow that starts from the carry and counts
  the cold rows above it. `offset_delta` is checked against the per-row
  walk, `rows_nat` against position lists on lines shaped like each size
  corpus, and a line of 10,000,000 rows past `u32::MAX` cells is stepped
  without allocating. The ignored `cold_encode_speed` times the encoder. New dependency: `lz4_flex` 0.14
  (MIT), with default features off and only its safe encoder and decoder.
  For the store below, the builder also reads back its open block, the
  open record included as a segment that goes on (`peek_all`,
  `peek_layout`), and says which links the last row holds (`row_linked`,
  `link_index`); a sealed block's link table can move out beside it
  (`take_links`, `decode_block_with`), so its entries can go while the
  block stays immutable. Trivial narrow ASCII records decode along an ASCII
  fast path in `decode_cells` with the same validation and fail-closed
  semantics as the general path. A block also seals when its layout frame reaches
  128 KiB (`Caps::block_layout`): stray spacers store no text, so a hostile
  row of them grows only the cell map; the decoder refuses a layout frame
  past the builder's ceiling before unpacking it. Upstream has no
  counterpart.
- Local changes: a grid of `Cell`s keeps its history past a fixed hot ring in
  that store (`grid/cold/store.rs`), behind `Storage`, as the design's
  sections 5.1, 5.3 to 5.8 and 5.13 specify. The ring holds the screen and at
  most `max(4 x lines, 256)` of the newest history rows, compacted as history
  rows were before, so no history costs more than it did; each row that
  scrolls past them is encoded into the store's open block on the parser
  thread from the cells it stores (a non-wrapping row's missing cells are
  default, so it encodes as the whole row would). Lines keep their numbers,
  and every row, `history_size`, `history_origin` and `display_offset` stay
  what the grid without the store gives. The line cap evicts from the oldest
  end, batching whole-line evictions per block before cutting into the oldest
  surviving line by rows (`Grid::forget_oldest_rows` takes a 64-bit count);
  a block's parsed layout outlives whole-line evictions from its front as an
  offset view, so the line feeds at the cap do not each parse it again;
  pinned views decode only blocks containing the requested cells. A line's
  last record owns its rows, so `line_start` skips intervening zero-row blocks
  by their row index. When the stored line state is available, a row read
  stops once the prefix covers the requested rows. The open block seals
  when a pinned view starts reading its cells or its multi-record layout;
  head-trimming a multi-block line (`trim_sealed_line_prefix` and
  `trim_open_line_prefix`) walks only the leading prefix segments needed to
  reach the cut, and sealing a continuing open line caches its reflow end
  (`open_reflow_pos`) so resuming across sealed blocks stays O(1) per row.
  Clearing history (`Grid::clear_history`), lowering the history cap into hot
  rows (`Grid::remove_oldest_rows`), and shrinking viewport height
  (`Grid::shrink_lines`) truncate hidden ring slots immediately via
  `Storage::truncate` so removed rows release `HyperlinkBudget` charges and
  cell extras at once.
  Before a taller screen pulls rows, at most the newest
  `pull + H - hot` cold rows move back into the ring: whole lines while they
  fit, then the last rows of the next, which cuts that line; it goes on in
  the ring, the links only its moved rows used are given back, and when it
  grows again at its written width its last live record (at most one segment)
  is encoded again before the new rows. On a column change between widths of
  at least two columns, the open block seals and the cold pass recounts
  regular lines lazily from their layout frames alone (`step`, with a
  direct layout-byte fast path for clean blocks) with zero cell decoding and
  zero row materialization: lines below the [top-row anchor](../docs/design/scrollback-compaction.md)
  add `k' - k` to `display_offset`, and the line crossing it adds `offset_delta`.
  The open newest line steps through `step_open` and decodes
  only the blocks its carry overlaps to start the hot pass; irregular runs
  and the line after each run decode through `reflow_ref` / `reflow_ref_open`
  and stay materialized as raw entries until evicted or promoted. Side-table
  states that become natural again drop, dead links prune without decoding
  via record-local reflow spans, and 64-bit block prefix sums rebuild. The
  hot pass then runs `grow_columns` or `shrink_columns` over the hot ring
  and screen starting from the carry, passing the new cold row count
  (`rows_above`) so screen-fill padding and cursor row counts include cold
  history; after line-cap truncation (cold rows first) and display-offset
  clamping, widening promotes at most `lines + H - hot` newest cold rows back
  into the hot ring if hot rows merged below that floor. One-column resizes
  and non-reflowing resizes promote all cold rows first. Clearing partial
  wraps reads cold rows back without `PARTIAL_WRAPLINE` (a per-block epoch)
  instead of rewriting them, and strips materialized raw entries in place.
  `Index<Line>` serves the cold rows near the view from a window of copies
  that every `&mut` path moving the view or its rows refreshes, 16 rows past
  each side; any other cold row is built into an append-only arena that the
  next change clears, at most the screen and 32 rows (a read past that gets a
  blank row and fails a debug assertion; `grid::unbounded_cold_reads`, in test
  and fuzzing builds, lifts the bound for test oracles that index every row),
  and `Grid::cold_fallback_reads` counts those. The store itself is made with
  the first row that goes cold, keeping its fixed footprint at most 1 KiB by
  allocating read caches lazily on first read, and dropped when history is
  cleared; its statistics (including per-cause decode counters) and
  `ColdStore::check_invariants` exist only in test and fuzzing builds. The calls
  in `grid/rows.rs` read cold rows from layout records, or decode one block at a
  time into a single reused scratch row (emptied between visits so it retains no
  extras or links), never into the arena; a row's written end and whether it is
  clear come from layout records too, and post-resize reads of natural
  single-record narrow lines (`is_fast_natural_trivial_rec`) bypass general
  line-resolution overhead while matching exact cell output. Decoded blocks (at
  most 2 MiB of retained heap, including
  `Layout::map` and unique `Arc<CellExtra>` / combining-mark buffers) and
  parsed layouts (1 MiB) are cached behind `RefCell`, a fixed amount of read
  memory per pane: full-block bulk visits keep nothing, partial-block visits
  (such as line-by-line scans) reuse the 2 MiB LRU cache, and visits covered
  by the view window skip block decoding, so reading history never makes a
  line cost more than its row did; `Grid` is no longer `Sync`, and is only
  used under the terminal's lock. `Storage::eq` compares cold rows via `visit`
  rather than `Index` so equality never fills the indexing arena. A block
  keeps its links beside it with the live records that use each (pruning dead
  links across head trims, tail cuts and narrowing via record-local reflow
  spans without decoding), and drops a link once none does, so the OSC 8
  budget charges what live cells hold. One accounting detail changes (section
  5.13): history rows that leave give their link charges back at once, where
  the ring kept them until it reused the rows. `Clone` shares sealed blocks.
  With `serde`, a grid writes its cold rows rebuilt at the current width after
  the ring's, the ring's form, and reads back without a store. `GridCell`
  gains hidden items, `COLD` and four conversions that are identities for
  `Cell`; other cell types, grids created or resized past 65,535 columns
  (promoting all cold rows back into the ring), and test or fuzzing builds
  that switch the store off (`grid::with_cold_config`) keep all history in the
  ring.
  `grid/cold_store_tests.rs` runs grids with the store (hot rings of 1 to 8
  rows, caps from one cell up) against grids without it on random output,
  resizes, view scrolls, line caps, clears, links and screens, comparing every
  row, count, reader and link charge after every step and checking block row
  ownership every 16 steps. It tests pinned reads and reflowed navigation
  against the ordinary grid, and tests each part of
  the store, including history memory line by line against the grid without
  the store (counted by the test binary's allocator), fixed store footprint,
  and read memory for a 300 x 100 view of rows with 30 combining marks a cell;
  `grid/cold_tests.rs` runs full-terminal differential tests and scripted
  regressions covering lazy column-change reflow, multi-block carries,
  spacer-only carries, irregular runs, `rows_above` screen fill, row-suffix
  promotion bounds, decode-cause counters, and ignored performance-lane tests
  for all 20 section 7.2 corpus bytes-per-line ceilings, 1M/10M section 7.3
  cold-pass timings, and 1M-line full-grid decode-cause counters; `term/reader_tests.rs` also runs its readers over a two-row hot
  ring; `grid/compact_tests.rs` runs without the store. Upstream has no
  counterpart.
- Local changes: line and screen erases (`EL 0/1/2`, `ED 0/1/2`, `DECSEL`,
  `DECSED`), `ECH`, `ICH`, `DCH`, `LF`, `IND`, `RI` (`reverse_index`), and `BS`
  at column 0 or the left margin (`backspace`) clear `input_needs_wrap` after
  operating at the stored cursor, matching xterm (`ClearRight`, `ClearInLine2`,
  `ClearScreen`, `InsertChar`, `DeleteChar`, `xtermIndex`, `RevIndex`).
  `ED 3` leaves `input_needs_wrap` set because it clears scrollback only;
  all-protected spans under `EL 1/2`, `ED 1/2`, `DECSEL 1/2`, and
  `DECSED 1/2` leave it set as in xterm's `ClearInLine2`; `ICH` clears it
  even outside left/right margins while `DCH` ignores calls outside margins;
  and `DECIC`/`DECDC` (`scroll_columns`) shift cells through
  `insert_blank_cells` and `delete_char_cells` without clearing pending wrap.
  `input_char` clears `input_needs_wrap` before calling `wrapline()`, so
  printing with `DECAWM` off after `CBT` clears pending wrap while right-edge
  prints under `DECAWM` off, combining marks, and 1-column wide glyphs retain
  their wrap state. Upstream leaves `input_needs_wrap` set across all of these,
  so a character printed afterwards wraps onto the next row instead of printing
  in place. Not checked against upstream `master`.
- Local changes: `Term::title` and `Term::title_stack` store `Option<Arc<str>>`
  so `push_title` is O(1) with zero byte amplification across repeated pushes,
  and `Term::set_title` enforces `MAX_TITLE_BYTES` (4,096 bytes, truncated on a
  UTF-8 char boundary) as defense-in-depth. `HyperlinkBudget::admit` also treats
  an empty address from `vte` as `Hyperlink::refused()` without allocating, and
  `Term::clipboard_store` rejects OSC 52 base64 payloads over
  `MAX_OSC52_BASE64_BYTES` (2 MiB) before decoding. Not checked against
  upstream `master`.
- Local changes: `Term` records DEC mode 2026 (synchronized output) as the
  parser dispatches its set and reset, so DECRQM answers `1` inside an update
  and `2` outside one. The vendored `vte` parses an update as it arrives, so
  the reply leaves at once, in order with the output around it. The parser
  resets the mode when it ends an update at ESU, at the timeout or at the
  byte cap. RIS and DECSTR keep the mode, because neither ends the parser's
  update. The graphics journal no longer carries out-of-band sync markers.
  Upstream `master` at `966f93a3` (2026-12-06) still reports the mode as
  always reset.
- Upstream status, checked 2026-09-30: crates.io's newest `alacritty_terminal`
  is still 0.26.0, published 2026-04-06. Alacritty's `master`, at `d692748d`
  from 2026-08-31, is `0.26.1-dev`. Since
  [alacritty/alacritty#9035](https://github.com/alacritty/alacritty/pull/9035)
  merged on 2026-08-26, it caps combining marks at 9 per cell, so upgrading to
  that line means choosing between upstream's 9 and this copy's 30. `master`
  has none of the other changes above. The restore clear guard (added
  2026-11-13) is Kettle-only and has no upstream counterpart.
- Excluded: the 46 MB upstream terminal reference fixture corpus and its
  explicit reference-test target. This crate is excluded from root workspace
  membership, so `cargo test --workspace` covers the patched behavior through
  Kettle's public terminal-parser integration but does not run package-owned
  targets. Retained direct unit tests cover the mode stack, monotonic history
  origin, selection eviction, alternate-screen semantics, graphics-event
  ordering/coalescing, overflow recovery, region scrolls against the
  row-by-row swap, the query replies (including Neovim's exact undercurl
  and truecolor probes), the restore clear guard, compact history rows
  against full-width ones, the row readers against their previous
  versions, and the cold-line codec and rewrap against the grid's reflow;
  run them with
  `cargo test --locked --manifest-path vendor/Cargo.toml --target-dir
  target/vendor-check -p alacritty_terminal`.

### Extended OSC colours

The terminal engine adds five special-colour slots after existing dim colours,
plus six default-off attribute-colour mode bits in `Colors`. VTE maps OSC 4/5
aliases, OSC 105 resets and OSC 6/106 mode controls without changing dynamic
colour indices. `vte::ansi::colors` converts finite X colour-space triples with
a fixed D65/sRGB profile when the `std` feature is enabled. The formulas follow
[Xlib colour spaces](https://www.x.org/releases/X11R7.6/doc/libX11/specs/libX11/libX11.html)
and the [sRGB conversion reference](https://www.w3.org/TR/css-color-4/#color-conversion-code).
The continuous CIE Lab low-light inverse and channel-clipping policy are
intentional differences from Xlib's historical conversion/profile pipeline.

DEC private mode 5 adds a display mapping to the existing `Colors` mode byte.
It swaps foreground/background and ANSI black/white pairs on indexed reads and
writes, leaving cell data intact. RIS clears the mapping; DECSTR and OSC special
resources otherwise keep their existing lifetime. Named mode parsing and private
save/restore/query use the same engine state.

Remove the `[patch.crates-io]` entry and this directory after upgrading to an
upstream release that contains all of these fixes.

## `cosmic-text-0.19.0`

- Source: crates.io `cosmic-text` 0.19.0.
- Upstream revision recorded in the crate's `.cargo_vcs_info.json`.
- License: MIT OR Apache-2.0; both upstream license files and the changelog are
  retained. The README is not: it is a gallery of screenshots that are not
  vendored, and its image links would not resolve.
- Local change: backports pop-os/cosmic-text commit
  `1e0074c83926041c16f9ee76afafe91819927013` ("fix: don't panic on lines with
  mixed-direction paragraph separators", 2026-08-08), which no release carries
  yet. `ShapeLine::build` asserted that every bidi paragraph in a line shares
  the first one's direction. cosmic-text splits lines only on CR and LF, while
  the bidi algorithm also ends a paragraph at U+2029, NEL and FS, so a line
  holding those between left-to-right and right-to-left text failed the
  assertion. The line is now laid out in its first paragraph's direction. The
  change is `src/shape.rs` only, +6 -14, identical to upstream's.
- Local change: backports pop-os/cosmic-text commit
  `59089955e1b8` ("chore: bump fontdb to 0.24; drop ttf-parser cargo deny
  clause", 2026-07-30): `[dependencies.fontdb]` goes from `0.23` to `0.24`.
  fontdb 0.24 reads font tables itself, so the unmaintained `ttf-parser`
  (RUSTSEC-2026-0192, #36) leaves the graph, and the text stack shares the
  fontdb that usvg already uses. The commit's other files, upstream's
  `deny.toml` and examples, are not vendored. The media worker is built on its
  own (`-p kettle-media-worker`), so it still gets none of fontdb's file or
  system-font features.
- Local change, Kettle's own (not an upstream backport):
  `BufferLine::set_ltr_override` and `ShapeLine::build_with_ltr_override`
  shape a whole line as one left-to-right run at level 0, without the line's
  bidi analysis; `ShapeLine::build` is unchanged. Kettle lays out terminal rows
  in bidi display order itself (`kettle_core::bidi`) and positions each cell's
  glyph by its visual column, so the shaper must not reorder or mirror those
  rows again; chrome text keeps automatic direction. `src/buffer_line.rs` and
  `src/shape.rs`. Re-check on any upgrade: the change has to be carried
  forward or replaced by an upstream equivalent, and
  `kettle-render`'s `pane_rows_shape_left_to_right_without_mirroring` test
  fails without it.
- Local change, Kettle's own (not an upstream backport): font fallback no
  longer shapes a run with faces whose character maps prove they cannot fill
  a cluster it is missing. Upstream's last fallback stage shapes the run once
  with every face in the database, building a shape plan for each, and
  nothing remembers the result, so a screen of characters no installed face
  covers held the event loop for seconds and did so again for every row
  shaped later. `FontFallbackIter` now reads each face's character map,
  without loading the face, from the subtable harfrust 0.5 shapes with (its
  `find_best_cmap_subtable`, including the symbol remapping), and passes over
  a face that maps none of the missing clusters' characters, their canonical
  decompositions or their compositions. Whenever that cannot be shown, the
  face is tried as upstream tries it: a face whose map does not parse, has no
  subtable harfrust would use or uses Mac Roman; a right-to-left run, whose
  characters harfrust may draw mirrored; and a cluster holding a character
  harfrust can draw without mapping it (default-ignorables, its fallback
  spaces, U+2011, tabs, and the Hebrew, Thai and Lao blocks, Lao because the
  Thai shaper splits its SARA AM). `FontSystem` remembers a cluster only when
  every face's map was read and none maps a character it needs, then skips
  the walk for a run whose missing clusters are all remembered. It holds up to
  4096 clusters of at most 64 bytes and is cleared when full, so a screen with
  more distinct such clusters reads the maps again, and in `db_mut`.
  Verified: shaping matched the unpatched crate, face and glyph, for every
  scalar from U+0080 to U+2FFFF and U+E0000 to U+E01EF in five contexts and
  for a list of multi-character clusters (Latin with marks, Arabic, Lao,
  Thai, Devanagari, emoji sequences, right-to-left lines with brackets), on
  the bundled faces and on a macOS system font database. That is evidence,
  not a proof, for other databases. The crate gains a dependency on
  `icu_normalizer` 2.4, already in the graph through `kettle-render`, three
  `#[doc(hidden)]` counters on `FontSystem` (`fallback_shape_count`,
  `loaded_font_count`, `coverage_check_count`) and a `#[doc(hidden)]`
  `fallback_coverage` module for tests. `src/font/coverage.rs` is new;
  `src/font/fallback/mod.rs`, `src/font/system.rs`, `src/font/mod.rs`,
  `src/shape.rs`, `src/lib.rs` and `Cargo.toml` change. Re-check on any
  upgrade of cosmic-text or harfrust: the exemptions and the subtable order
  copy harfrust 0.5, and `kettle-render`'s `fallback_walk_tests` fail without
  the change.
- Upstream status, checked 2026-10-16: both commits are on
  pop-os/cosmic-text's `main`, and crates.io's newest `cosmic-text` is still
  0.19.0, published 2026-04-22, before either.
- Excluded: the registry marker, generated lockfile, upstream CI metadata and
  helper scripts, the README and its screenshots, the bundled test fonts,
  samples, the integration tests and benchmarks that read them, and
  `deny.toml`. Their `[[test]]` and
  `[[bench]]` stanzas, the benchmark-only development dependencies, and the
  package's `[profile.test]` (ignored for a non-root package) are removed from
  the local manifest.
- Validation: unlike the crates below, this one is not a member of
  `vendor/Cargo.toml`. As a member, its optional editor and `no_std` features
  would pull `syntect` and friends into `vendor/Cargo.lock`, and the vendor
  audit deliberately admits no exceptions. The product workspace compiles the
  crate through `[patch.crates-io]`, and `kettle-render`'s
  `paragraph_separator_shaping_tests` shape such lines through both `Buffer`
  and `BufferLine`; they fail against the unpatched release. The retained
  upstream unit tests and doctests (4 and 3) passed when this copy was made,
  run from a scratch workspace member.

Remove the `[patch.crates-io]` entry and this directory only after upgrading to
a cosmic-text release that contains both upstream commits and an equivalent
replacement for Kettle's `set_ltr_override` and `fallback_coverage` changes.

## `vte-0.15.0`

- Source: crates.io `vte` 0.15.0.
- Upstream revision recorded in the crate's `.cargo_vcs_info.json`.
- License: Apache-2.0 OR MIT; both upstream license files and the README are
  retained.
- Local changes: a DEC 2026 synchronized update is parsed as it arrives.
  Upstream holds every byte from BSU to ESU in a 2 MiB buffer and replays it
  at ESU, at the timeout or at the cap, so a query inside an update went
  unanswered until then. Here `Processor` keeps only the update's deadline
  and the bytes parsed inside it: BSU opens an update or restarts the open
  one's timeout, any `CSI ? ... 2026 ... l` ends it, `stop_sync` ends it at
  the embedder's timeout, and the update ends once 2 MiB have been parsed
  inside it. Ending one dispatches the reset of mode 2026 to the handler.
  Kettle holds the pane's last frame on screen instead. This also drops the
  2 MiB buffer each `Processor` allocated. `SYNC_UPDATE_TIMEOUT` is public,
  so Kettle bounds a pane's held frame by the parser's own timeout.
  Terminal queries reach the handler: XTVERSION (`CSI > q`), DEC private
  device status (`CSI ? Ps n`), and the bodies of DECRQSS (`DCS $ q`) and
  XTGETTCAP (`DCS + q`), kept across reads in a buffer bounded at 1 KiB; a
  longer body is reported without its contents so it is answered as invalid.
  The parser unhooks on ESC, CAN and SUB alike, so `Perform` gains
  `dcs_terminated_by_st`, called after `unhook` only when the string ended
  with ST: the 8-bit `0x9C`, or an ESC whose very next byte is `\`. A query is
  answered only then; one that CAN, SUB or another sequence cuts off gets no
  reply.
  DEC mode 2031 is a named private mode (`ColorSchemeReports`), and 2027 is
  `GraphemeClustering`. CSI REP dispatches to `Handler::repeat_char`, whose
  default preserves legacy scalar repetition while Kettle can repeat a cell's
  complete retained cluster.
  Ground-state text goes out in runs: `Perform::print_ascii` receives each
  run of printable ASCII (`0x20..=0x7e`) found via an 8-byte word scan, which
  ends the run at the lowest flagged byte of the word without a byte loop,
  and `Handler::input_ascii` takes it
  from the ANSI performer. Both default to the old character-at-a-time
  `print`/`input`, so other performers and handlers see no change.
  A split UTF-8 character consumes only its own bytes and follows the same
  text and control dispatch as a character received in one read.
  SGR 53 and 55 dispatch explicit Overline and CancelOverline attributes.
  Semicolon-delimited RGB colors consume all three channels before validation.
  XTMODKEYS tells restore from disable. Upstream's `ModifyOtherKeys::Reset` is
  split in two. `Restore` covers `CSI > 4 m` and a parameterless `CSI > m`,
  which the parser reads as `CSI > 0 m`. `Disable` covers `CSI > 4 ; 0 m`.
  Upstream maps `CSI > 4 m` and `CSI > 4 ; 0 m` to the one `Reset` and ignores
  `CSI > m`. A sub-parameter or an extra parameter now leaves the sequence
  unhandled. DECSTR (`CSI ! p`), which upstream drops as unhandled, reaches a
  new `Handler::soft_reset_state` hook. It is kept apart from RIS's
  `reset_state` so that a program sending DECSTR from terminfo `is2` or `rs2`
  while it initializes cannot clear the screen and the scrollback.
  LF, VT and FF dispatch to `Handler::newline`, which adds the carriage
  return LNM (mode 20) asks for, instead of `Handler::linefeed`; IND and NEL
  keep their own fixed meanings. Upstream calls `linefeed`, so the mode was
  accepted and reported but never applied (found by esctest2's
  `test_SM_LNM`, 2026-10-30).
  One unrelated single-token fix: an OSC debug log borrowed its buffer
  redundantly, which upstream's own `#![deny(clippy::all)]` rejects from Rust
  1.97 onward under `clippy::useless_borrows_in_formatting`. Drop the fix if a
  later upstream release already carries it.
  In `std` mode `Parser::osc_raw` is capped at `MAX_OSC_RAW_BYTES` (2 MiB):
  an OSC past the cap releases the buffer immediately and is dropped cleanly in
  `osc_end` without panicking, and `osc_end` drops any transient allocation
  past `OSC_RAW_RETAIN_CAPACITY` (4,096 bytes) so large OSCs never permanently
  pin heap per pane. The ANSI handler caps OSC 0/2 titles to
  `MAX_TITLE_BYTES` (4,096 bytes on a UTF-8 char boundary) before allocating,
  rejects OSC 8 URIs past `MAX_HYPERLINK_URI_BYTES` (4,096 bytes) and ignores
  `id` parameters past `MAX_HYPERLINK_ID_BYTES` (256 bytes) before allocating
  `String` (signalling an oversized URI as an empty-URI `Some(Hyperlink)` so
  handlers mark covered cells refused without allocating), and skips formatting
  in `unhandled()` when debug logging is disabled while capping formatted log
  output to 256 bytes. OSC 8 also refuses an address when the parser reports
  an ignored C0 byte in its parameters, and joins `;`-separated address chunks
  as bytes so any non-UTF-8 address takes the same refused-cell path instead of
  collapsing an invalid chunk to an empty string (`11cd928f9`). Other OSC
  commands still receive the filtered bytes. `parse_legacy_color` rejects `#`
  color strings whose hex digit count is not 3, 6, 9, or 12 before slicing and
  shifting (preventing shift-overflow panics in debug/fuzz builds and
  wrapped-shift misparses in release builds on long inputs), and
  `parse_rgb_color` parses `split('/')` without collecting a `Vec` while
  rejecting empty or over-4-digit components directly.
- Upstream status, checked 2026-09-30: crates.io's newest `vte` is still
  0.15.0, published 2025-02-02. alacritty/vte's `master`, at `abeae765` from
  2026-02-28, has none of the changes above, the OSC log fix included.
- Excluded: the crates.io registry marker, generated lockfile/build output,
  upstream CI metadata, parser-log example/demo fixture, and unrelated
  documentation sample. This crate is excluded from root workspace membership.
  Run its retained ANSI parser unit tests directly with
  `cargo test --locked --manifest-path vendor/Cargo.toml --target-dir
  target/vendor-check -p vte --features ansi`.

Remove the `[patch.crates-io]` entry and this directory after upgrading to an
upstream VTE release that carries an equivalent of every behavior change
above. The vendored
`alacritty_terminal` implements the `Handler` methods this copy adds and uses
the `Restore` and `Disable` variants, so it does not build against an upstream
`vte` that lacks them.

## `portable-pty-0.9.0`

- Source: crates.io `portable-pty` 0.9.0.
- Upstream revision recorded in the crate's `.cargo_vcs_info.json`.
- License: MIT; the upstream license is retained.
- Local changes: adds an opt-in `MasterPty::take_nonblocking_writer` contract.
  The Windows ConPTY backend places only the caller's byte-pipe handle in
  `PIPE_NOWAIT`, so writes return partial/zero progress when conin is full. The
  synchronous handle passed to `CreatePseudoConsole` remains unchanged, as
  required by the Windows API. The ConPTY loader no longer probes a bare
  `conpty.dll`; Kettle does not support sideloaded OpenConsole, so it resolves
  only the system `kernel32.dll` exports and cannot execute a DLL found through
  the application directory, working directory, or `PATH` during pane creation.
  A second opt-in command-builder flag creates Windows automation children
  suspended, assigns them to a shared kill-on-close Job Object, and resumes only
  after assignment succeeds. The assignment happens inside `CreateProcessW`'s
  owning backend because attaching from Kettle after spawn leaves an
  unavoidable window in which immediate descendants do not inherit the job.
  Rollback proves a failed assignment/resume really terminated the suspended
  process; cloned killers retain the same Job handle without a fallible
  duplication step. Job accounting exposes whether a live descendant can still
  write before Kettle closes ConPTY, and process-handle signalling
  disambiguates the valid exit code 259 from `STILL_ACTIVE`.
  A third opt-in, `CommandBuilder::set_require_cwd`, hands the configured
  `cwd` to the OS unchanged. Upstream replaces a `cwd` that is not a directory
  at spawn time with the home directory, so a directory deleted after Kettle's
  automation checked it would relocate the command. With the opt-in the spawn
  fails instead. Interactive panes leave it off and keep the HOME recovery.
  On Unix, `CommandBuilder::shell_arg` gives the default program arguments.
  It still starts as a login shell, with `-` and its name as `argv[0]`, and
  the arguments follow. Upstream panics on any argument for the default
  program, so Kettle could not hand the user's fish its `-C` startup without
  naming the shell itself and losing that login `argv[0]`.
  On Unix, `CommandBuilder::set_argv0` preserves a client's original invocation
  name independently of its executable path, so reconnect can launch multicall
  clients outside Kettle's PATH in the correct mode. Serialized builders without
  the new field retain their existing invocation behavior.
  On Unix, `CommandBuilder::resolve_program` names the executable a spawn
  would run, through the same `PATH` search, child working directory and
  access checks, so Kettle's shell startup inspects that same file. Relative
  and empty `PATH` entries count from the child's directory, as at spawn.
  Relative executable paths with a slash, such as `scripts/build`, resolve
  from the child's directory, just like `./scripts/build`.
  On Unix, dropping the master writer now closes only its duplicate descriptor
  and never writes a newline or VEOF byte into the terminal; deliberate EOF
  remains Kettle's live-termios `PtyStdin::try_signal_eof` path.
  Between `fork` and `exec` the Unix child makes only direct system calls and
  async-signal-safe library calls, and never allocates. It marks inherited
  descriptors close-on-exec instead of closing them, so std's exec-error
  channel still reports a failed `exec`, and the public
  `unix::close_random_fds`, which closed them, is gone. Linux uses one
  `close_range(3, ~0U, CLOSE_RANGE_CLOEXEC)` call when the kernel accepts it.
  ENOSYS, EINVAL, or EPERM falls back to opening `/proc/self/fd` in the child
  and reading it with raw `getdents64` into a fixed stack buffer. Each checked
  numeric entry is marked close-on-exec except the directory's own descriptor,
  which is opened close-on-exec and closed after enumeration. Open, read,
  malformed-record, and descriptor-marking failures fail the spawn rather than
  accept a partial sweep. There is no parent descriptor snapshot: another
  thread can open a descriptor between such a snapshot and `fork`. macOS 11
  and later mark the descriptors the kernel lists through
  `proc_pidinfo(PROC_PIDLISTFDS)` into a buffer the parent allocates before
  `fork`; older macOS kernels can omit high descriptors from that list, so
  they are not asked. When that list is unreadable or fills its buffer, macOS
  walks descriptor numbers below `kern.maxfilesperproc`, read in the parent
  before `fork`, independently of either process limit: lowering the hard
  limit does not close descriptors already open above it. An unreadable,
  unusable, or over-1,048,576 bound fails the spawn instead of silently missing
  descriptors or hanging. These fallbacks cover descriptors left above a
  later-lowered soft limit (audit finding v004). On any other Unix every
  spawn fails with `ErrorKind::Unsupported` before the command is resolved or
  any `fork`: this copy has no
  complete descriptor list there, and a walk bounded by either
  `RLIMIT_NOFILE` value misses a descriptor left open above a limit lowered
  afterwards. Kettle ships for Linux, macOS and Windows only, so no shipped
  build takes that path; a port to another Unix must first add that system's
  own complete enumeration, tested with a descriptor above lowered hard and
  soft limits and a failing-`exec` control. A test built on every Unix host
  pins that the function the generic branch returns gives no limit-derived
  bound; that the branch calls it, and that the refusal comes before the
  command is resolved, is checked only by the test that goes through the
  spawn entry point. That test is built only on such a Unix; it has never run
  on a real one, only on Linux with this file's Linux `cfg` renamed so that
  Linux took the generic path (2026-11-20), where it passed and failed
  against the previous code. The macOS list still avoids the full walk on normal
  pane spawns. Tests isolate limit changes in a subprocess, leak fd 5000 (or
  the highest available lower number), lower the soft limit below it, and
  probe it with `fcntl` in the executed child. A test-only flag captured before
  `fork` forces the Linux enumeration and macOS walk; synthetic `getdents64`
  records test unaligned reads, malformed lengths/names, and numeric overflow
  on every Unix test host.
  On Unix the passwd lookup for the login shell and home directory calls
  `getpwuid_r` with a buffer it owns and checks each field for NULL. Upstream
  calls `getpwuid`, whose buffer the whole process shares, so two panes
  spawning at once race, and it reads both fields without a NULL check. A
  child killed by a signal reports the shell's `128 + N` exit code and keeps
  the number in `ExitStatus::signal_number`. Upstream reports 1 for every
  signal, the same code as `exit 1`. On Windows, program lookup appends each
  `PATHEXT` entry to the requested name, so `foo.bar` finds `foo.bar.EXE` as
  Windows does. It skips directories and empty extension entries and uses
  non-UTF-8 entries as they are. Upstream replaces the name's extension and
  panics on empty or non-UTF-8 entries. `REG_EXPAND_SZ` values are decoded byte pair by
  byte pair instead of through a misaligned `u16` slice, terminated before
  `ExpandEnvironmentStringsW` reads them, and kept unexpanded when expansion
  fails. `WinChild::kill` reads `TerminateProcess`'s result the right way
  round, treats a child that has already exited as killed, and returns the
  outcome instead of discarding it. If the exit-code query or the wait
  fails, the caller gets the error. Upstream reports a failed query as "still
  running" and ignores a failed wait. Running out of handles is an error
  rather than a panic. Polling a `WinChild` as a future starts one waiter
  thread per child, which owns its handle for the whole wait. Upstream starts
  a thread on every pending poll and closes the handle that thread waits on.
  Validation-only maintenance also replaces an uninitialized Win32 attribute
  buffer with initialized storage and applies behavior-preserving lint cleanups
  required by Kettle's warnings-denied direct-package clippy gate. Five
  additional Unix-only cleanups apply Rust 1.97's suggestions for redundant imports,
  borrows, conversions, and `Option` dereferencing. Drop those cleanups if a
  later upstream release already carries them. From the 5.7.0 audit (not yet
  checked upstream): the waiter keeps completion and the registered waker
  under one lock, so a waker registered after completion is woken at once
  instead of never.
  Windows `NonblockingPipeWriter::write` caps each `PIPE_NOWAIT` attempt at
  4 KiB and halves the write length down to 1 byte on zero progress before
  returning `WouldBlock`, so writes larger than the pipe buffer or remaining
  partial quota still make progress. Unix `pre_exec` includes `SIGPIPE` in its
  `SIG_DFL` reset list so child shells always inherit default `SIGPIPE` even
  when the host ignores it.
  On macOS, concurrent `openpty` calls can fail with either sign of
  `ENXIO`. Retry only allocation before spawning a child. Normal builds
  wait up to 15 ms across four retries. Mac test fixtures use eight retries
  over 5.1 seconds to tolerate longer contention on shared runners.
  Both 0.9.0 and upstream `5bd1a6af` (2026-12-23) return the first error.
- Upstream status, checked 2026-09-30: crates.io's newest `portable-pty` is
  still 0.9.0, published 2025-02-11. WezTerm develops it in the `pty/`
  directory of wezterm/wezterm, whose `main` is at `cab25161` from 2026-09-29.
  - One fix above is on `main` but in no crates.io release.
    [wezterm/wezterm#7709](https://github.com/wezterm/wezterm/pull/7709),
    which landed 2026-06-07, reads `TerminateProcess`'s result the right way
    round.
  - The writer's drop typing a newline and EOF is
    [wezterm/wezterm#7898](https://github.com/wezterm/wezterm/issues/7898),
    open, with no pull request yet.
  - `pre_exec` closing std's exec-error pipe is
    [wezterm/wezterm#7742](https://github.com/wezterm/wezterm/issues/7742)
    and [wezterm/wezterm#7893](https://github.com/wezterm/wezterm/issues/7893),
    both open. Open pull request
    [wezterm/wezterm#7743](https://github.com/wezterm/wezterm/pull/7743) marks
    the descriptors close-on-exec as this copy does, but still lists them by
    reading `/dev/fd` after `fork`, which allocates.
  - The panic on an empty `PATHEXT` entry is
    [wezterm/wezterm#6499](https://github.com/wezterm/wezterm/issues/6499),
    open.
  - `main` has none of the other changes above. It has also moved the Windows
    backend from `winapi` to `windows-sys` in
    [wezterm/wezterm#8073](https://github.com/wezterm/wezterm/pull/8073), so
    the Windows changes will need porting, not reapplying.
- Excluded: the crates.io package's registry marker, generated lockfile, and
  standalone examples. Their explicit target stanzas and example-only
  development dependencies are removed from the local manifest; the optional
  `serde` dependency is retained and annotated for dependency auditing because
  generated derive code uses it when `serde_support` is enabled. This crate is
  also excluded from root workspace membership. Kettle exercises the public
  path through its PTY regressions; run the retained package-owned native unit
  tests directly with
  `cargo test --locked --manifest-path vendor/Cargo.toml --target-dir
  target/vendor-check -p portable-pty --features serde_support`. The feature is
  intentional: it compiles the backward-compatible default for the new
  containment field and its enabled round trip on every native vendor gate.

Remove the `[patch.crates-io]` entry and this directory after upgrading to an
upstream release that carries an equivalent of every behavior change above.
Kettle calls `take_nonblocking_writer`, `set_process_tree_containment` and
`set_require_cwd` directly, so it does not build against a release without
them.


## `arboard-3.6.1`

- Source: crates.io `arboard` 3.6.1, checksum
  `0348a1c054491f4bfe6ab86a7b6ab1e44e45d899005de92f58b3df180b36ddaf`.
- Licenses: MIT or Apache-2.0; both licenses and the upstream README are retained.
- Local changes (2026-11-17): disable default features only for the `env_logger`
  dev-dependency to remove unmaintained `humantime` (RUSTSEC-2026-0542) from the
  vendor validation graph; the retained tests need no logger features.
- Patch: share Kettle's URI-list classifier across Linux clipboard backends
  and native Wayland drops. `file://localhost` names an absolute local path,
  foreign lists return no paths, and a received list is refused whole if
  malformed or over the 1 MiB, 32-path, or 16 KiB-per-URI limit. CRLF line
  endings are removed before decoding, and encoded `%0D` stays in the name.
  The classifier uses the same `url` crate as the product.
- Patch: the macOS image reader uses the current `image::ImageReader` name
  for the same type, avoiding a deprecated alias in warnings-denied builds.
  macOS uses the current typed Core Graphics constructors and removes only
  redundant unsafe blocks; pixel layout and ownership remain unchanged.
- Patch: read X11 INCR segments as any type, so each one is deleted and the
  owner can send the next. xclip answers every target with its own type; asked
  for a file list first, as a paste does, its 1 MiB+ transfer was left waiting
  on an undeleted segment, and the text read after it timed out (4 s for each
  of six formats). A transfer of another type is drained, then refused. Upstream
  `master` reads segments the same old way (checked 2026-10-16). The drain of a
  refused transfer is bounded (four seconds and 4,096 segments, not renewed by
  each segment), so an owner that keeps sending cannot hold a read forever.
- Patch: the X11 image and file-list acquisitions of a default paste share the
  bounded property/INCR reader. PNG transfers allow 64 MiB plus one sentinel
  byte, the cap Kettle's Wayland route has, and an image that reaches the
  sentinel is refused; URI lists allow 1 MiB plus one byte. Each acquisition has
  an absolute two-second deadline that correctly typed, nonempty INCR chunks
  cannot renew. Bounded INCR buffers grow geometrically via `try_reserve_exact`
  up to `max_bytes` instead of reallocating by the exact chunk length on every
  segment.
- Patch: add `get_text_bounded`, `ReadBounds`, and
  `Error::{LimitExceeded, Timeout}` so text reads enforce a byte ceiling and
  absolute deadline before collecting clipboard data, enabling
  `Win32_Globalization` on Windows to size UTF-16 clipboard text with
  `WideCharToMultiByte` before copying.
- Patch: rewrite the `wrap_html` header-length expression as the five field
  lengths plus four ten-digit offsets (the same value) so every `rustfmt`
  version agrees on its layout.
- Patch: Linux and Windows share a bounded PNG decoder. It sets limits before
  reading the header. Windows DIBV5 uses the same checks before allocating
  pixels. Images over 16,384 pixels a side or over 256 MiB in either the
  decoded format or RGBA8 return `Error::LimitExceeded`.
- Patch: for Windows DIBV5 bitfields, `image` 0.25.10 expects the extra 12 bytes
  of RGB masks written by Snipping Tool. When the pixels follow the header
  directly, present a V3 header with the same inline masks to avoid skipping
  the first 12 pixel bytes.
- Patch: on Windows, `add_cf_dibv5`, `add_png_file`, and `Set::file_list`
  guard `GlobalAlloc` handles with an RAII `GlobalFree` guard disarmed only
  after `SetClipboardData` succeeds, avoiding `HGLOBAL` leaks on `GlobalLock`
  failure and replacing the erroneous `DeleteObject` calls on
  `SetClipboardData` failure.
- Patch (2026-11-20): `Clipboard::with_macos_pasteboard_name` opens a named
  macOS pasteboard instead of the general one. It is hidden from the docs and
  used only by tests: Kettle's native test of a late pasteboard owner, and the
  vendored round-trip test, each own a uniquely named pasteboard and never
  touch the system clipboard. Reads and writes go through the same code as the
  general pasteboard's.
- Upstream: backport the decoder line from
  [b4e0616](https://github.com/1Password/arboard/commit/b4e061622caa1356425f81073d9685166017c7f9).
  On 2026-10-14 the latest published version was still 3.6.1. The upstream
  encoder change is not needed for reading Nautilus clipboard data.
- Excluded: registry markers, generated package lock, original manifest,
  standalone examples and their tools. Only example target stanzas are removed
  from the normalized manifest; test dependencies and optional features remain.
- Validation: `just vendor-clipboard-check` formats and lints on the current OS.
  macOS round-trips native image pixels and text on a private named pasteboard
  without touching the clipboard.
  Windows tests PNG and DIBV5 decoding and image limits in memory.
  Linux runs display-free URI and PNG limit tests, plus X11 local-file and
  INCR regressions against xclip under `xvfb-run`. PR CI installs both tools.
  Nautilus copy/paste remains a separate native GNOME check.

Remove this copy and its root patch entry when a released arboard includes the
CRLF decoder correction and reads INCR segments of any type, and Kettle bounds
the paste reads and the PNG decode on its own side.

## `wgpu-hal` 30.0.2

The OpenGL backend must assign texture units after linking when Naga emits
GLSL without explicit resource bindings. OpenGL 3.3 drivers can advertise
`GL_ARB_compute_shader` while using GLSL 330. Inferring binding support from
that extension leaves the grid and tab text sampling the color atlas for mask
glyphs. The local change uses Naga's own GLSL version check. As of
2026-12-05, upstream 31.0.1 still uses the compute check. Remove the patch
once the resolved release uses the emitted shader's binding capabilities.

The crates.io archive `wgpu-hal-30.0.2.crate` has SHA-256
`a57452fe453658e141aafdb09de1028afa498805fab518238ddf372a518813ff`.
The published library sources, build script and licenses are retained.
The examples, their manifest entries and the package lockfile are omitted.
`src/auxil/renderdoc.rs` also guards `RENDERDOC_GetAPI`'s out-pointer against
null before dereferencing it.
The product workspace exercises the patch in
`kettle-render`'s `gl_capture_renders_grid_and_tab_text` test.

## `zbus` 5.19.2

Linux accessibility requires zbus 5. In `connection/socket/unix.rs`, check
that the user lookup succeeded and returned a name. Remove the patch when
upstream checks the result or [the accessibility stack upgrades](../docs/AUDIT-DEFERRED.md#security-and-boundaries).

The crates.io archive `zbus-5.19.2.crate` has SHA-256
`ab2f4ff70bd33dde7eeb4f4cc8d227d919fdbb45227c26ea72e4e343fb9ffd7b`.
It supplies the library, MIT license, README, manifests and revision.
Examples, integration tests, benches, their manifest entries and the package
lockfile are omitted.
