# Terminal conformance

Part of the [Testing overview](../TESTING.md). The pinned esctest2 and ucs-detect suites and their recorded results.

`just conformance` runs two outside suites in a live Kettle window opened at
exactly 80x25 cells. They are local runs, not CI gates: both need a desktop
(on Linux, wrap the recipe in `xvfb-run -a`), and
`scripts/check-conformance.py` fetches them into `target/conformance` at pinned
versions rather than vendoring them: esctest2 (GPL-2.0) by commit and
ucs-detect from PyPI into a private virtual environment. In addition,
`crates/kettle-core/src/term/conformance.rs` runs in-process regression tests
during `cargo test -p kettle-core` (including xterm pending-wrap behavior for
`EL 0`, `ED 0`, `ECH`, `ICH`, `DCH`, `VPA`, and `LF`).

**esctest2** (`just conformance-esctest`) checks escape sequences against
xterm. It reads screen cells with DECRQCRA, which Kettle does not answer: a
checksum reply would let any program reading the terminal's input probe the
screen. The script replaces that one check with `kettle ctl read_cells`, read
after a cursor-position report proves the terminal has parsed everything
before it, and keeps DECRQCRA's origin-mode offset by asking the terminal for
DECOM and its margins. The run fails when the set of failing tests differs
from `scripts/conformance-esctest-expected.txt`, which groups every known
failure by reason; `--update` rewrites it and puts new failures under an
unclassified heading to triage.

On 2026-10-30 Kettle 5.7.0 passed 259 of 567 tests and failed 265 (xterm
itself is expected to fail 43). Triage found six failures in controls Kettle
implements: CUU and CUD stopping at the margins only under origin mode,
DECSC/DECRC dropping origin mode, DECALN leaving the margins and cursor, and
LNM never applied. Those fixes and the seven mode 1048 tests brought 5.7.1
to 272 passed and 252 failed.

The 2026-10-31 margin follow-up passes 327 tests and fails 197, with no new
failures. DEC mode 69 and DECSLRM now cover origin-relative positioning,
reports, editing, wrapping, tabs and rectangular vertical scrolling. Partial
scrolls retain surrounding columns and do not add rows to history; a wide glyph
straddling a margin is cleared as a unit to preserve cell pairing. Portable
regressions also cover wide cells, selection, vi movement and graphics.
Seven-bit DECSCL selections reset terminal state and disable horizontal
margins below level 4; mode reports are unavailable below level 3. Requests
for raw eight-bit C1 replies leave the existing state unchanged. This does
not establish full VT compatibility. The expected list retains the remaining
protection, rectangle, column-editing, reverse-wrap, colour, mode-report and
window-policy cases under their actual feature dependencies.

The character-protection follow-up removes another 30 failures: the native
suite passes 357 tests and matches 167 remaining expected failures, with no
new failures. Character-protection regressions in the vendored engine exercise DECSCA,
SPA/EPA, DECSEL/DECSED, ordinary EL/ED/ECH, SGR independence, cursor
save/restore, status reports, wide-cell overwrites and erasure at pending
wrap. They use escape sequences through the real parser; the initial cases
fail with the implementation reverted. The focused native esctest subset
also checks the existing xterm rule that selective erase respects ISO
protection, which the suite labels as a reference compatibility exception.
A subset run does not compare the global expected list; check its reported
failure count explicitly and run the complete suite for integration.

The rectangular copy/fill/erase follow-up removes another 24 failures: the
native suite passes 381 tests with 143 expected failures and no new failures.
Portable rectangular-operation tests cover parser dispatch, defaults, clipped
coordinates and destinations, page-number clamping, origin-mode margins,
overlap with complete cell attributes, unchanged cursor and pending wrap,
DEC versus ISO protection, selective-erase attributes, and wide-cell boundaries.
A separate whole-glyph reference checks 2,048 horizontal overlapping-copy
combinations across four mixed CJK rows. A leading-spacer regression fails
with its cleanup disabled and verifies unrelated preceding-row protection.
These controls require VT level four or above.

The column-editing and reverse-wrap follow-up passes 413 esctest tests,
with 111 expected failures and no new failures: another 32 cases now pass.
The adapter explicitly selects xterm's post-383 reverse-wrap profile, which
separates mode 45 from mode 1045; the suite's legacy default expects different
mode-45 behavior. With that profile the focused native subset passes all
50 tests. Portable cases also cover clipped counts, cursors outside margins,
protected wide spacers in history, old full-row wraps after changing margins,
partial continuation annotations through rectangle operations and margin
changes, pending wrap, resets, and the existing cell-size cap.

The attribute/mode/report follow-up passes 439 native esctest cases, with
85 classified expected failures and no new failures: 26 more cases now pass.
A completed repeat verified the result after an earlier run's process-table
cleanup timeout; the failed cleanup run is not counted as a harness pass.

Portable attribute-operation cases cover stream versus rectangle extents,
printed spaces versus undrawn blanks, cumulative set/toggle/reset operations,
preserved text/colours/protection/cursor state, and DECRQSS extent/blink round
trips. Mode save/restore is tested in both directions and across multiple
modes; MoreFix tests explicitly negotiated on/off behavior and reset to the
legacy tab rule. Status-report cases verify fixed modes, absent peripherals,
and continued refusal of checksum queries. Blink rendition is stored and
reset independently of bold while rendered text remains steady.

The keypad/Backarrow/no-clear follow-up passes 444 native esctest cases,
with 41 known bugs and 82 classified expected failures. Five more cases pass:
DECNKM and DECBKM reports, VT5 no-clear selection, and the two DECNCSM
set/query cases. The last two require adapting esctest's xterm-specific
window-resize precondition: Kettle supports no-clear independently of window
resizing. The adapter removes that precondition only for those two named
cases, retains every behavior assertion, and leaves geometry tests unchanged.
`just conformance-adapter-self-test` checks both successful and failing
assertions and the unaffected option decorators; it runs in the strict gate
and native CI matrix. An initial run reported two unexpected-pass errors
from that precondition; it is retained as diagnostic evidence, not counted
as the final conformance result.

Portable cases cover every split of the no-clear sequence, VT4 versus VT5,
mode save/restore, cursor homing in one-row panes, wide cells, selections,
retained-graphics events, alternate screens, RIS and DECSTR. Backarrow tests
exercise configured startup bindings, explicit BS/DEL negotiation, modifiers,
Kitty precedence and reset. Save/restore regressions retain both Backarrow
flags, cover every control-sequence split, replacement saves and reset-cleared
snapshots, and assert actual key bytes from parsed Control-H and EscapeSequence
settings. Immediate save/restore before negotiation preserves each startup
binding; explicitly negotiated BS and DEL survive intervening changes. Removing the negotiated-key binding override
makes the keyboard regression fail; removing the modes makes the core
regressions fail.

The screen-reverse follow-up passes 457 native esctest cases, retains 41
upstream known-bug results and matches 69 expected failures with no new failures.

Screen-reverse regressions exercise every split of query/set/reset/save/restore,
DECSTR preservation and RIS reset. Palette updates made while reversed are
checked after returning to normal video. Native GPU captures in both text paths
verify default background reversal, explicit RGB preservation, SGR inversion
and exact frame restoration across cached captures. Removing mode activation
makes the pixel regression fail. Cursor tests preserve explicit custom colours.

The extended-colour regressions exercise all seven floating colour formats,
known sRGB primaries and neutral values, signed/scientific components, invalid
and degenerate inputs, and every split of palette, dynamic and special-colour
OSC sequences. Special-colour tests cover alias queries, reset isolation,
default-off modes, ANSI override and retained OSC resources through resets.
The native esctest run passes 456 cases, retains 41 upstream known-bug cases
and has 70 explicit expected failures, with no new failures. Twelve special-colour
cases now pass. Fixture setup uses the suite's black/white defaults and resets
special resources between cases; every original test assertion remains intact.
A native GPU regression exercises all five attributes in both renderer paths;
removing the render hook makes it fail. The fixed D65/sRGB conversion is a
portable policy: differences from esctest's X server conversion and physical
xy input validation are explicit exceptions. Its RGB values are not substituted
into the implementation.

Synchronized output (DEC 2026) tests in `term::conformance` cover each row of
issue #1051: DECRQM, DSR 6, DSR 5, DA1 and kitty `a=q` inside an open update
answer at once and in wire order, a cursor position report counts the text the
update drew, DECRQM 2026 answers `1` inside and `2` outside, and an update
ends at the timeout and at the 2 MiB cap. The frame hold has its own tests:
`term::sync_update_flush_guard` (run-out, resize), `app::frame_hold` (a held
pane through a cursor blink, another pane's output, ESU and the timeout, over
real PTYs) and `backend::sync_hold_tests` (the CPU frame of a held snapshot).

ANSI keyboard-mode tests exercise defaults, every chunk boundary, RIS,
DECSTR, capability withdrawal, fixed headless reports, and hardware-report
refusal. Real PTYs cover split UTF-8 against a child's unfinished control and
synchronized-update source changes and deadlines. Hard reset clears partial
local controls, including a reset inside a synchronized update. Queue fixtures cover
backpressure, stopped readers, parser acknowledgment, rejected messages,
keyboard lock, and mouse/focus ordering without local echo. A pasted echo of
over 64 pieces releases the graphics gate and terminal lock between pieces,
parses one piece per hold, and leaves the grid cell for cell as one parse of
the whole message does; a real PTY shows the child answering only after the
last piece. Removing lock activation, the echo-before-write barrier, parser
separation or the pieces makes the corresponding regressions fail. The two native KAM/SRM conformance cases pass;
the full integrated conformance run verifies the 67 intentional policy
exceptions. No case in that list remains an unexplained missing feature.

The integrated run records **459 passes, 41 upstream known-bug results and
67 intentional expected failures**. The known-bug count is not a pass count:
the pinned suite's decorators can skip a test before its assertions or catch a
failure as `KnownBug`. In addition to the individually named 67 exceptions,
the following table accounts for all 41 known-bug results under this profile.
Names below are the suite's test method names with the common `test_` prefix
omitted.

| Count | Cases | Selected policy or coverage limit |
| --- | --- | --- |
| 11 | `APC_8bit`, `DECID_8bit`, `HTS_8bit`, `IND_8bit`, `NEL_8bit`, `PM_8bit`, `RI_8bit`, `S8C1T_CSI`, `S8C1T_DCS`, `S8C1T_SPA_EPA`, `SOS_8bit` | Decorators require `disableWideChars`. This UTF-8 profile does not enable legacy eight-bit control processing. |
| 19 | `DECRQM_DEC_DECAAM`, `DECRQM_DEC_DECARM`, `DECRQM_DEC_DECARSM`, `DECRQM_DEC_DECCANSM`, `DECRQM_DEC_DECCRTSM`, `DECRQM_DEC_DECESKM`, `DECRQM_DEC_DECHDPXM`, `DECRQM_DEC_DECHEM`, `DECRQM_DEC_DECKBUM`, `DECRQM_DEC_DECKPM`, `DECRQM_DEC_DECMCM`, `DECRQM_DEC_DECNAKB`, `DECRQM_DEC_DECNULM`, `DECRQM_DEC_DECOSCNM`, `DECRQM_DEC_DECPCCM`, `DECRQM_DEC_DECRLCM`, `DECRQM_DEC_DECRLM`, `DECRQM_DEC_DECVCCM`, `DECRQM_DEC_DECXRLM` | Fixed or unmodeled device/peripheral modes; the suite marks these unsupported or permanently reset. No hardware capability is fabricated. |
| 3 | `DECRQSS_DECELF`, `DECRQSS_DECLFKC`, `DECRQSS_DECSMKR` | Locator, local function-key and modifier-key settings are unmodeled. |
| 1 | `DECSCL_RISOnChange` | Upstream explicitly does not try this case. Portable reset tests are separate evidence, not a native pass of this test. |
| 2 | `DECSED_doesNotRespectISOProtect`, `DECSEL_doesNotRespectISOProtect` | Selective ED/EL retain xterm-compatible ISO protection. ISO protection also applies to ordinary ED/EL/ECH; DECSERA remains DEC-only. |
| 5 | `ManipulateSelectionData_default`, `SMTitle_SetHexQueryHex`, `SMTitle_SetHexQueryUTF8`, `SMTitle_SetUTF8QueryHex`, `SMTitle_SetUTF8QueryUTF8` | Decorators require `xtermWinopsEnabled`. Clipboard/title disclosure and program-controlled window policies remain enforced. |

These classifications document this pinned run; the expected-failure guard
compares the 67 failing test names. It does not independently freeze the suite's
41 known-bug decorator outcomes. Neither count establishes complete VT, xterm
or Unicode conformance.

**ucs-detect** (`just conformance-ucs`) measures how many columns the
terminal gives Unicode text, against `wcwidth`. Kettle 5.7.0 scored 99.6% on
narrow and 94.9% on wide characters, where the misses are the 26 regional
indicators, which `unicode-width` makes one column wide. Grapheme clusters
score low, 0.7% for emoji ZWJ sequences, 50% for VS16, 0% for VS15, and 84%
across 85 languages, chiefly Indic conjuncts. Kettle measures each codepoint
separately in that release, so a cluster takes the sum of its codepoints'
widths. New terminals now default to Unicode 18 extended-grapheme cells (mode 2027);
`grapheme-clustering = false` restores scalar layout. These historical scores
do not measure the new default.

`just grapheme-tables-check` reproduces the generated tables from the pinned,
licensed inputs without network access. Patched-engine tests run all 853
Unicode 18 boundary vectors and a million-scalar stream with finite context.
UI `c08_` regressions cover default emoji clusters, the config opt-out,
DECRST/DECSET/DECRQM, RIS/DECSTR for both defaults, Settings translations and
reload isolation through real pane creation. Core `grapheme_` tests cover
portable mode/query/reset/save semantics, UTF-8 splits,
regional indicators, modifiers, Indic conjuncts, zero-width prefixes, storage
limits, late VS16, VS15 narrowing, margins, insertion, REP, overwrite,
copying, search and reflow. The vendored `grapheme_width_tests` additionally
check Mc marks (including GCB=Extend), Indic conjuncts, the Sinhala ZWJ
tailoring, Thai/Lao spacing vowels, standalone modifiers, VS15 spacer cleanup,
and scalar-mode preservation. Their edge, DECSLRM, autowrap and insertion
matrices check cursor columns and cell flags; UTF-8 split and storage-cap
cases check streaming state. ASCII accent regressions assert the actual cells,
cursor, spacer flags and rows after insertion and bottom-margin autowrap;
core cases also cover UTF-8 splits, margins, history and the scroll journal.
They fail on the old production shortcut, independently of the ASCII run
comparison. Core regressions check resized cluster columns
through copying, search and reflow. Selector regressions check interrupted VS16
after combining marks, ZWJ and VS15, and Prepend plus VS15 after width saturation.
They exercise mode 2027, UTF-8 splits, cursor and spacer state, screen and DECSLRM
edges, autowrap, insertion, ignored-control interruptions and discarded scalars.
Core cases also check edge wrapping and selection, search and reflow columns.
The final-width regressions retain all 32 Javanese/Grantha trailing-virama
sequences and 17 singleton mismatches from the full mode-on measurement of
candidate `35048`. They check the generated six-scalar Mc/virama exception,
the non-excluded U+1B43 neighbor, Grantha's unchanged cluster boundaries, every
UTF-8 split, mode-off compatibility, edge/margin/insert behavior, and A8FA's
shaping-base eligibility. Saturated positive and zero-width prefixes must
retain the first spacing base through later selectors and ZWJ tails, including
attributes, hyperlinks, semantic navigation, search, selection and reflow.
The `35048` measurements precede these fixes; source regressions do not replace
a fresh full on/off native measurement of the rebuilt candidate. Unsupported
tofu capability does not establish font coverage, and matching the reference
on these cases does not establish universal Unicode column conformance.
Portable renderer regressions derive scalar-mode snapshots and same-style row
groups for A8FA before a selector plus Thai SARA AM, and before an unattached
modifier. They check the original emoji classification, cover fresh-cursor
overwrite, and keep A8FA as the shaping anchor of a stored cluster after mode
2027 is disabled. These classification checks do not establish column or
host-font raster coverage; the vendor and core width controls above check
columns separately.
Renderer tests exercise shaping metadata and row
keys, plus real headless GPU pixels for both renderer settings, unsupported ZWJ
fallback, monochrome presentation and cached cursor frames. Tests that cannot
obtain a GPU report an explicit `GRAPHEME_*_GPU_SKIP`; a portable test pass does
not establish pixel coverage.

Menu chrome is pinned by headless GPU pixels. `kettle-render`'s
`menu_levels_and_pickers_paint_rounded_panels_on_a_soft_shadow` checks each open
menu level and a picker card for rounded corners, a shadow that fades out and
sits heavier below, an inset selection with no accent rail, and a picker query
and caret above the card. `submenu_covers_its_parents_selection_labels_and_shadowed_edge`
checks that a submenu's panel and shadow cover its parent's selection and
labels, `submenu_edge_hides_its_parents_selection_and_labels` that its bordered
edge is opaque where it crosses them, and `an_open_menu_covers_a_toast_beneath_it`
that menus cover toasts. `picker_status_band_text_draws_inside_its_card` checks
that a picker's pinned status lines show in the secondary text colour inside its
card, where the shared menu text pass is cut out.
`menu_visual` checks that the corners of everything the menu changed stay
untouched. `kettle-ui`'s `painted_menu_rows_match_hit_testing_and_accessibility_bounds`
holds pointer hit testing and screen-reader bounds to the renderer's painted
rows, `kettle_render::context_menu_row_rects`. Without a GPU the pixel tests
print a skip and pass.

`kettle-render`'s `emoji_shaping_tests` use only the bundled JetBrains Mono
Nerd Font for default-emoji/VS16 raster measurements, VS15 exclusion,
aspect-ratio fitting and single-image fallback. A separate host-font test
checks supported ZWJ and skin-tone compositions; it reports `EMOJI_FONT_SKIP`
when a host lacks coverage. Portable glyph-emission tests check one shared
scale and preserved shaped offsets for lightning plus a combining acute in
both renderer settings and both 2027 modes, without a GPU. A portable Indic
ZWJ classification test excludes non-emoji from the single-image rule; a
host-font test also verifies the two-image Devanagari Sangam MN conjunct,
reporting `INDIC_FONT_SKIP` when that face is unavailable.
Arabic joining is checked against the isolated
form, with distinct initial, medial and final glyph IDs, cell metadata and
optional ligatures both on and off. The bundled fonts lack Arabic, so that
test requires a host fallback and reports `ARABIC_FONT_SKIP` if unavailable.
`arabic_join` checks reciprocal drawable seams, width-2 geometry, colour
ownership, missing tatweel, and base-only connector metrics with synthetic
glyphs. `arabic_join_tests` exercises the shared emitter without a GPU and
compares cursor masks with pane geometry in Grid and Legacy at 1x/2x. Host
faces are selected by name (Geeza Pro, Noto Sans Arabic, DejaVu Sans); absent
faces print `ARABIC_FONT_SKIP`. `KETTLE_ARABIC_FONT_DIR` can supply
`NotoSansArabic-Regular.ttf` and `DejaVuSans.ttf` for missing named faces;
they are loaded into the test's font database, without system installation.
The CPU continuity check composites mask coverage and requires an eight-connected
path above half coverage between joined base bodies. It allows a letter's
natural curve to leave tatweel's bitmap row, while rejecting disconnected
strokes and floating bridges. It checks the two joined groups of `مرحبا`
separately, preserving the nonjoining hah/reh boundary. The bidi GPU tests
assert flat-stroke continuity, word boundaries, style/selection ownership,
and cursor placement;
they print `ARABIC_GPU_SKIP` without an adapter. Those skips are not rendering
passes. Windows fallback rendering requires a separate native check.
`highlights_cover_the_drawn_width_of_arabic_words` draws a wide final sad at
the row start and after Latin text, and an isolated sad, under the current
and another search match and focused and unfocused selections, in Grid and
Legacy at 1x and 2x over fractional padding. Each named face draws sad wider
than its cell, and the test fails if a case does not overhang. The fill must
cover exactly the pixel columns the word is drawn over, cells included.
`highlights_cover_an_arabic_ligature_outside_right_to_left_text` does the
same for U+FDFD, a bidi neutral drawn many cells wide, in a row without a
layout and shown left to right before Arabic text; a face that draws it
within about a cell prints `ARABIC_LIGATURE_SKIP`.
`highlights_off_bidi_rows_stay_on_the_grid` keeps every fill on cell edges
with `bidi = false`, on the alternate screen and in rows without Arabic or
right-to-left text, and `a_selection_outline_follows_the_arabic_overhang`
requires the outline of a low-contrast selection at the widened edge, not
the cell edge. `HighlightReach` and the outline's pixel spans have unit
tests that need no GPU or font: two runs reaching into one gap meet at its
middle, text drawn across a whole run reaches on past it, and runs whose
reach meets trace one perimeter. The U+FDFD test also draws the ligature
across another one-cell match and requires its ink past that match covered.
`emoji_ink_is_fitted_without_changing_grid_widths_or_baselines` checks actual
glyph instances using the bundled font in both renderers and both 2027 modes;
it reports `EMOJI_SIZING_GPU_SKIP` without an adapter.

`emoji_fit_tests` pin how an emoji reaches the screen at 13, 14 and 17 px and
1x, 1.5x and 2x. Without a GPU or any emoji font, they check that the fitted
rectangle is whole pixels inside the row less its margin and fills it in one
dimension, that a sliver of an image at a cluster's edge keeps a pixel inside
the fitted rectangle, and that the grid emit draws each image of a cluster
(lightning, and lightning plus a combining acute) 1:1 from an image of exactly
that size, through a synthetic glyph source. The block cursor's claim on a
cluster is checked against the cursor buffer's eight-image limit without a
GPU. `emoji_raster`'s unit tests check the area resampler on integer and
fractional ratios, upsampling, linear-light averaging of colour (black beside
white is sRGB 188) and a transparent pixel whose colour must not tint its
neighbour, and that sources stay bounded: no strike above 256 ppem, and no
outline above 512 ppem for any font size. Header-only fixtures reject oversized
bitmap dimensions before decoding. Synthetic COLR fixtures retain partial-alpha
colour and the normal upload's premultiplied encoding; straight-alpha fixtures
retain their existing results.
`an_outline_emoji_is_an_area_average_of_its_larger_outline` checks the outline
path with the bundled lightning on every host. With a colour emoji face (Apple
Color Emoji on macOS, Noto Color Emoji on the Ubuntu runner image, Segoe UI
Emoji on Windows), `a_colour_emoji_is_an_area_average_of_its_source` compares
😀, ❤️ and 👩‍💻 against an independent per-pixel integration, in linear
light, of the source each must use: the largest strike for a bitmap face, the
larger outline for a COLR one. It reports `EMOJI_FONT_SKIP` without a face or
when the face lacks every fixture. The GPU tests draw lightning and a
colour 😀 in a real frame (1:1, inside the row), compare an emoji cell with the
block cursor on and off it in an opaque window (no pixel may change), and
check that one glyph fitted at two widths keeps two images and that a font-size
change drops every image and placement of the old size; they report
`EMOJI_FIT_GPU_SKIP` or `EMOJI_CURSOR_GPU_SKIP` without an adapter.
The portable cursor-cache test checks retained keys and renderer transitions.
`an_emoji_cursor_retains_prepares_and_refreshes_after_moving_off` checks unchanged
frames' `chrome_prepares` and `text_prepares`, moving onto text and another emoji,
and replacing the cursor cell. It reports `EMOJI_CURSOR_RETAIN_GPU_SKIP` without
an adapter.

`symbol_fit_tests` pin one-column symbols. Without a GPU, they check which
codepoints are fitted (symbols, not letters, wide text, box drawing or Nerd
Font icons), that a fitted rectangle is whole pixels inside its column and
row at its aspect ratio, that the grid emit fits only a lone symbol through a
synthetic glyph source, and that the bundled font keeps its own `⚠` while a
symbol it lacks goes to a monospaced face. The frame tests draw `X⚠X`, `X★X`,
`X⬆X`, `X⏺X` and `X⎇X` with the host's faces, and `⚠` and `●` in columns
narrower than the bundled font's glyphs, and require both `X`s to match the
same row with the symbol in the background colour (a taller face moves the
row's baseline) outside an eighth of a column of the symbol's edges; they also
check that `⚠` is drawn in the configured font, that the block cursor over a
fitted symbol changes no pixel, and that letters, CJK, emoji and Nerd Font
icons keep their images. They report `SYMBOL_FIT_GPU_SKIP`, `SYMBOL_FACE_GPU_SKIP` or
`SYMBOL_CURSOR_GPU_SKIP` without an adapter.

Chrome titles draw emoji as the grid does. `title_fitting_never_splits_an_emoji_sequence`
fits a title holding a ZWJ sequence, two adjacent flags, a skin tone and a
keycap at every column budget through the tab, path, pane and single-line
fitters, and checks that every grapheme left is whole. It needs no GPU or
font. `emoji_graphemes_measure_as_wide_as_the_colour_face_draws_them` checks
that a keycap or a text symbol with U+FE0F measures two columns, as the colour
face draws it, while text presentation keeps one.
`a_fitted_title_fits_its_budget_when_a_mark_joins_the_ellipsis` cuts titles
where U+FE0F follows a line separator, so the kept selector joins the
ellipsis, and checks every fitter stays within its budget.
`a_tab_format_joining_the_title_still_leaves_it_room` checks that a tab format
whose fixed text joins the title's grapheme (`#{title}`, `{title}` followed by
U+FE0F) still gives the title its columns.
`chrome_text_keeps_the_lines_set_text_gives_it` checks, with the bundled face
alone, that chrome text with emoji keeps `set_text`'s lines and endings
(U+2029, CR LF, a trailing newline) and asks for the emoji face exactly on
each line's emoji sequences, not on U+FE0F after a space or an ellipsis.
`chrome_titles_ask_for_the_colour_emoji_face_on_whole_emoji_graphemes`
names a fixture colour-emoji family, renders two tabs, the tooltip, a focused
pane's titlebar and the GNOME header's lone title, and checks that each emoji
grapheme, and nothing else, asks for that family at regular weight on all its
bytes and keeps the line's other attributes. It needs an adapter but no emoji
font. With the host's colour-emoji face,
`chrome_titles_draw_emoji_in_the_colour_emoji_face` checks that a tab title,
the bold focused pane title and the bold header title shape each of those
graphemes to the glyphs the face gives it alone: one flag glyph where the face
has flags. It compares only graphemes the face draws itself, reports the rest
as `CHROME_EMOJI_FACE_LACKS`, and requires the flag and the check mark. A
grapheme drawn as one glyph must not draw half a cell past the columns
`display_width` gives it. It reports `CHROME_EMOJI_FACE_SKIP` without such a
face. Only a
host whose cascade reaches a text face with regional indicators first, such as
FreeSans on Ubuntu desktops, shows the old two-letter flag.
`chrome_titles_stay_on_one_line_in_every_lane` fits an ASCII title and the
emoji title to every lane from 40 to 400 px, in a tab and a pane titlebar, and
requires one laid-out line each: an exact fit used to wrap its tail out of the
lane at 273 and 312 px with the bundled face.

`kettle-render`'s `mark_fallback` unit tests need no GPU. They check the
combining-class table, the placement maths (gaps, stacking, below marks that
never rise, above marks that sink halfway, aligned and double classes), whole
pixel rounding, the quarter-line overflow limit and the bounded cache. With
the bundled JetBrains Mono alone, anchored marks (`Z\u{308}`, `q\u{323}` and
mark-to-mark stacks) keep their place; unanchored ones (`#\u{301}`,
`@\u{323}`), `.case` substitutes and a dot after a composed `Aacute` clear
their base; and with `mkmk` turned off a stacked acute no longer follows the
diaeresis. `mark_fallback_tests` render headless frames: font-placed marks
use an isolated database of bundled JetBrains Mono and Fira Sans and must be
pixel-identical with fallback placement removed. Portable fixture checks verify
the selected glyphs and faces, zero-offset anchors, and the shaped offsets
controlled by `mark` and `mkmk`; Fira Sans anchors the grave below that
JetBrains Mono lacks. A steady frame or zoom must reuse the cached placement,
a row laid out late must still be placed, and a focused block cursor must
cover a moved mark with its inverted
copy. Switching between a moved-mark cell and a built-in shade also checks
that only the current cell contributes cursor patch bounds, with queue and
mapped uploads and pixel-identical crops in both blink phases. `cursor_marks`
tests grow the cursor's own atlas past its first texture
across several cells and check when it must be replaced. The bundled cases
run on every GPU host; `Z\u{324}\u{308}`, `a\u{300}\u{316}` and a tall stack
need a host fallback face and report `MARK_FONT_SKIP` without one. Without an
adapter the tests report `MARK_GPU_SKIP`.

Core `overline_is_independent_and_reported_and_reset` covers SGR 53/55,
DECRQSS, reset, saved cursor attributes and decorated blanks. Parser and
renderer tests cover attribute dispatch and top-of-cell quads, including
conceal and coexistence with underline/strikeout. The esctest expectation
file has no SGR 53 exception to remove. Live conformance and rendering remain
separate acceptance checks.

The generator round-trip check runs with implicit text encodings treated as
errors on every platform. It generates into a temporary directory, compares
the bytes with the checked-in tables, and rejects missing or stale output.
Unicode inputs and generated Rust are explicitly UTF-8, including on Windows
where the default encoding may be a legacy code page.

Compare the same candidate in both modes with fresh output directories:

```sh
python3 scripts/check-conformance.py ucs --kettle /path/to/kettle --grapheme-mode off --ucs-all --out /private/run/ucs-off
python3 scripts/check-conformance.py ucs --kettle /path/to/kettle --grapheme-mode on --ucs-all --out /private/run/ucs-on
```

The pinned ucs-detect suite normally enables clustering when supported. The
`off`/`on` adapter holds the mode throughout the suite, including language
measurements, and forces an actual DECRQM query inside every mode context. It
writes `mode2027.json` and restores the
previous mode on success or failure. An unsupported or unconfirmed fixed-mode run
fails before measurements. `auto`, the default, retains the upstream context;
none of these options changes expected widths, scoring or capability reports.
`--ucs-all` forwards the pinned tool's `--all` flag and includes every width-table
entry; without it upstream measures only
contested entries. Fixture launches remove inherited color overrides so Blessed
queries the terminal capabilities. The parent environment is unchanged.


The 2026-11-01 macOS run used ucs-detect 2.3.8 with `--ucs-all`, the same
candidate binary and fresh panes in each mode. All ten recorded mode contexts
confirmed support and the requested state. These are the suite's reported case
counts, including its cached language results, rather than independent samples.

| Measurement | Cases | Mode off | Mode on |
| --- | ---: | ---: | ---: |
| VS15 | 158 | 0.00% | 0.00% |
| VS16 | 426 | 50.00% | 100.00% |
| ZWJ emoji | 1,445 | 0.69% | 100.00% |
| Regional-indicator pairs | 262 | 100.00% | 100.00% |
| Single regional indicators | 26 | 0.00% | 100.00% |
| Fitzpatrick modifiers | 5 | 100.00% | 0.00% |
| Narrow codepoints | 36,254 | 99.94% | 99.93% |
| Wide codepoints | 44,568 | 99.94% | 99.99% |
| Language sequences, 118 language entries | 25,043 | 94.35% | 79.17% |

These scores compare with the tool's width model, not solely with mode 2027,
and predate the cluster-width corrections. In that run VS15 retained its
allocated width and standalone modifiers attached to the preceding cell,
measuring zero advance. All 3,651 directly measured language mismatches in
that mode were one cell versus the tool's expected two; another 1,565 failures
inherited those results from a language sharing the sequence. The current
width rules address those spacing-mark/conjunct, VS15 and modifier cases;
portable regressions do not establish new ucs-detect percentages. Narrow-codepoint
differences included zero-width prefixes and marks, soft hyphen, and two Khmer
width choices; the five remaining wide-codepoint differences were the same
modifiers. The full YAML retains each mismatch. Rerun the live suite before
claiming updated scores or complete Unicode rendering conformance.


The 2026-11-18 run measured the 6.0.0 candidate on Ubuntu 26.04.1 under Xvfb
with software rendering, with ucs-detect 2.3.8 and `--ucs-all` in fresh panes
in each mode. esctest passed 459 cases, kept the 41 upstream known-bug cases
and failed exactly the 67 cases in `scripts/conformance-esctest-expected.txt`,
with no new failures.

| Measurement | Cases | Mode off | Mode on |
| --- | ---: | ---: | ---: |
| VS15 | 158 | 0.00% | 100.00% |
| VS16 | 426 | 50.00% | 100.00% |
| ZWJ emoji | 1,445 | 0.69% | 100.00% |
| Regional-indicator pairs | 262 | 100.00% | 100.00% |
| Single regional indicators | 26 | 0.00% | 100.00% |
| Fitzpatrick modifiers | 5 | 100.00% | 100.00% |
| Narrow codepoints | 36,254 | 99.94% | 100.00% |
| Wide codepoints | 44,568 | 99.94% | 100.00% |
| Language sequences | 25,043 | 94.35% | 100.00% |

With mode 2027 off, Kettle keeps the legacy per-codepoint widths, so the
cluster cases score as they did before.
