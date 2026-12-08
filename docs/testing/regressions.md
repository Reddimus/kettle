# Feature regression checks

Part of the [Testing overview](../TESTING.md). Focused regression tests and how to run them, grouped by feature.

## Feature regression notes

Profile/layout UI regression coverage lives in kettle-ui's `menu_text_tests`,
`macos_menu::tests`, `app::profiles::tests` and `picker_text_tests`:
English/Spanish menu routes, profile lists including empty, native submenu
dispatch order, and the shared
Save Layout prompt prefix/caret. A subprocess with a temporary `XDG_CONFIG_HOME`
saves and reloads a split layout, checks picker discovery and validates the
palette's profile discovery without changing the real config directory.
The portable profile inventory regression blocks an injected enumerator while
menu dispatch uses the empty startup cache and then the last completed cache.
It checks coalesced refreshes and eventual latest results without reading owner
profiles. The shared blocked-enumerator fixture also exercises the production
new-tab row snapshot and submenu activation, terminal profile rows and palette
entries against the last completed cache. Refresh tests retain selected profile
actions and parent navigation when profiles change. Launch-worker tests block
validation before a stub process launcher, reject unlisted names, and check
failure reporting without starting a profile process. Existing menu-model tests
pass explicit profile slices, including empty lists. Run these portable cases
with `cargo test -p kettle-ui app::profiles` and
`cargo test -p kettle-ui profile_inventory_dispatch`.
Profile-cache regressions cover one admitted launch
validation under 64 repeated requests against a blocked injected enumerator,
admission returning while the first injected child is still being reaped,
exact-name/scan/spawn failures, first scan error versus successful empty,
last-good cache retention (including unconsumed results), and pending/empty
profile cycling. Palette tests use production list projection and geometry at
328/358/720-pixel widths in EN/ES with long queries, pinned non-action status,
Esc guidance, result scrolling, and ranked pointer/keyboard action identity.
Renderer tests cover shared status/card surface bounds and text damage keys.
Config tests use a private directory-path seam with real temporary directories
for missing/empty/unavailable scans, validation/order, existing caps and Unix
symlink/metadata failure behavior without changing process environment.

Run the focused crate tests, Clippy and required repository gates on the changed
source. Record physical regression controls and platform-specific results
separately from portable tests. Catalogue parity, source checks and formatting
do not establish compiled or live behavior.
Native rendering, OS directory opening, actual profile/window launches and
Spanish language acceptance still require a live UI pass.

The portable accessibility pane-lifetime regression uses window-less mux
fixtures and the production lifecycle drain with the accessibility adapter absent.
It closes split panes/tabs, reaps panes repeatedly, moves a tab between windows
in both directions, and checks that retained announcement text, output cursor,
serial, typing/input-row state and row IDs survive. Departed records are removed
by live pane ID even when cache and pane counts happen to be equal.

Portable Wayland tear-off geometry coverage exercises the same horizontal
strip layout used by painting, including centered single-tab custom headers,
window-button reservations, narrow/wide surfaces, non-default padding and tab
minimum widths, and fractional/double scales. Ordinary top/bottom/side grips
retain their offsets. These tests do not exercise a compositor grab; native
Wayland interaction remains a separate private-session check.

The shell path regression runs Fish integration from directories containing
spaces, quotes, `cx`, and `ctrl-x`. It verifies that source-location comments
in `bind` output cannot disable correlation or change stock key bindings.
Native bash and zsh tests also source generated agent functions and wrappers
with existing aliases and verify that both the functions and aliases survive.
Rust shell fixtures find executables through `PATH`, including custom prefixes
and relative entries, and skip files without executable permission.

> **Tip:** Check `Justfile` and the recipes below when isolating individual
> subsystems. Do not run the interactive live-UI smokes for documentation-only
> changes.

`kettle-vt::control` has a 14-state by 25-byte-class transition/event matrix,
UTF-8 shielding checks across all 64 continuation values and three outstanding
lengths, and bound checks for every open state. Its differential harness retains
both former strippers as test-only source snapshots. Existing exec and session
log stripping vectors run the shared implementation and both originals; ordinary
output must match an original exactly. A second log oracle adapts only ground C1
recognition, allowing cumulative intentional differences to be checked too.
The edge table sweeps every two-chunk split. A 65,545-byte bound case splits
at every offset near its introducer and its bound and at a prime stride
between them; other long cases use one-byte feeds and sweep the restart
boundary. One deterministic 1 MiB arbitrary-byte
stream uses random chunks of 1 through 8192 bytes and matches the unmodified
exec oracle over the whole stream. Stage 2 probes pin the extractor's distinct
C1, private-ESC and bulk-recovery policies. Run these with
`cargo test --locked --offline -p kettle-vt control::` and the consumer vectors
with the full `kettle-core` and `kettle` suites. The extractor benchmarks remain
in `crates/kettle-vt/benches/extract.rs`.

The `kettle-ui` tests selected by `sandbox_pattern_` cover safe and restricted
Lua pattern budgets: empty replacement expansions, expanded output bytes,
separate calls and iterators, protected calls, callback retirement, and budget
resets. `lua_pattern::tests::differential_lua54_patterns` compares ordinary
matching and replacement behavior against native Lua. For an offline run, use
`cargo test -j 2 --locked --offline -p kettle-ui sandbox_pattern_`, followed by
`cargo test -j 2 --locked --offline -p kettle-ui` for the full crate suite.

The renderer's `ime_preedit_` tests cover a single composition glyph with a
nonblinking block cursor and composition over existing terminal text with
`cell-width = 0.5`, in both grid and legacy modes. A portable shaping test also
checks that `cell-height = 0.5` retains the full composition line height in its
opaque background and text clip. The headless screenshots
require a GPU adapter and report a skip when none is available. Run
`cargo test -j 2 --locked --offline -p kettle-render -p kettle-ui ime_preedit_ -- --nocapture`
to see those skips, then run the same command without the filter for both full
crate suites.

The renderer's `horizontal_translucent_active_surface` tests check that active
horizontal tabs use the terminal background colour and composed alpha. Quad
coverage checks the rounded chrome hole, opaque band at alpha 1, accent line,
top and bottom bars, dark and light themes, and fractional display scaling.
The headless pixel test compares tab and terminal RGBA at opacity 0.86 for
titlebar and ordinary strips; it prints `TAB_SURFACE_GPU_SKIP` without an
adapter. Run
`cargo test -j 2 --locked --offline -p kettle-render horizontal_translucent_active_surface -- --nocapture`,
then the full `kettle-render` and `kettle-ui` suites.

The horizontal tab regressions cover a single tab at rest and on hover,
multiple tabs, optional hints when space is tight, and the shared close geometry
used by painting, hit tests and AccessKit. Run
`cargo test -j 2 --locked --offline -p kettle-render -p kettle-ui horizontal_single_tab_controls`
and `cargo test -j 2 --locked --offline -p kettle-render tab_controls_and_shortcut_hints`
for the visibility and bundled-theme contrast checks. The native titlebar
checker consumes `ui_geometry`'s per-tab `hovered`, `hint` and `close` fields;
`python3 scripts/test-native-titlebar.py` checks its scaled fixtures without a
live window. Full-size control metrics and contrast wiring have portable source
guards; these do not replace native titlebar screenshots.

Window-chrome regressions use `kettle-render`'s `solid_chrome_is_quiet`,
`inactive_tab_separator`, `shortcut_hint_fits_natural_advance` and
`tooltip_stays_inside_narrow` tests. `kettle-ui`'s
`narrow_chrome_keeps_active_title` checks 420 by 260 point top/bottom strips,
traffic-light insets, 1x/1.5x/2x scaling, active-tab overflow, control hit corners,
gaps, AccessKit bounds and the production `ui_geometry` serializer.
`new_tab_tooltips_translate` checks English/Spanish labels and live shortcuts.
`kettle-ui`'s `tooltip::tests` and `strip_tooltips_wait_for_a_rest` check
tooltip timing: the 500 ms rest, the one-second warm spell, a press hiding the
tooltip until the pointer leaves the control's place (a moment with no control
to name, while the press is held or a dropdown is open, is no leave), and a
single scheduler wake per deadline;
`a_clicked_tab_title_rearms_after_the_pointer_crosses_its_close_button` checks
that the place a press is held against is where its control is named;
`the_tooltip_clock_follows_moves_presses_leaves` guards the wiring.
`overflow_arrows_light_point_and_name_what_a_press_does` (`kettle-ui`) and
`overflow_arrows_prelight_like_the_other_flat_buttons` (`kettle-render`) cover
the arrows' hover, hand cursor, translated tooltips and anchor.
`a_cut_tab_title_shows_whole_in_a_tooltip` (`kettle-ui`) and
`a_tab_label_is_cut_only_when_the_strip_shortens_it` (`kettle-render`) cover
the full-title tooltip, `a_long_tooltip_ends_in_an_ellipsis_beside_its_control`
its line cap, `a_long_tooltip_takes_the_side_with_more_room_and_the_whole_width`
its placement, and `narrow_tab_titles_keep_the_start_that_tells_them_apart`
the end ellipsis below 16 columns.
`every_lane_button_is_a_24_pixel_target`,
`a_viewer_that_fitted_before_still_fits_with_full_targets`,
`a_short_lanes_buttons_never_reach_its_resize_edge`,
`a_minimum_bottom_gallery_keeps_its_edge_and_page_buttons`,
`a_lane_keeps_room_for_full_button_targets` (`kettle-ui`),
`a_hovered_lane_button_lights_its_chip`
and `browsing_past_an_end_is_not_a_live_button` (`kettle-render`) and
`moving_onto_a_lane_button_repaints_to_light_it` (`kettle-ui`) cover the media
lane buttons' WCAG 2.5.8 targets and hover fill.
`lane_button_tooltips_name_the_keys_the_lane_acts_on` checks every key a lane
button's tooltip names against the lane's own key handling, and
`lane_button_tooltips_share_the_clock_and_the_screen_reader_name` guards their
timing and names; `the_fullscreen_viewer_names_no_key_that_does_something_else`
ties the Esc a tooltip names to Esc's dispatch, and
`a_lane_buttons_tooltip_is_named_only_on_the_button` keeps a video picture
from naming its Play button. `the_toast_button_under_the_pointer_lights_alone`
(`kettle-render`) and `toast_and_notice_buttons_light_under_the_pointer`
(`kettle-ui`) cover the toast and notice buttons' hover, and
`an_actionable_toast_body_lights_under_the_pointer` the notification toast's body.
`a_tab_drag_resting_on_an_overflow_arrow_scrolls_the_strip` covers the
400 ms drag auto-scroll, and `a_tab_drag_at_the_end_rests_on_nothing` and
`the_last_drag_step_to_an_end_schedules_no_wake` that it schedules no wake
where the tab can go no further; the drag itself needs a
desktop.
Full render/UI suites and clippy remain required; native focus changes,
hover/press feedback, tooltip placement and Spanish acceptance need a desktop.

The `kettle-ui` `scrollback_receipt_hit` regressions exercise pill hit detection
and pane scroll actions with PTY-backed `WindowState` fixtures and the shared
receipt placement inputs. They cover a notice shifting an expanded receipt over
the pill, collapsed and nonoverlapping receipts, secondary and outside presses,
and independent panes and windows. Run
`cargo test --locked --offline -j 2 -p kettle-ui --lib scrollback_receipt_hit`.
These fixtures create no App, native window, renderer, clipboard or global UI
services. Native and control event dispatch still require a live integration pass.
The button acts on release: the same fixtures check that a press only arms it
and that a release elsewhere, over another pane's button or under a receipt
does nothing. `scrollback_receipt_hit_a_covered_jump_button_is_neither_hovered_nor_pressed`
covers a real pane's button with a real persistent notice, the search bar's
geometry, a receipt and a dialog, and checks the hover state, the press and
the release under each: the hover, the hand, the press and the release all
ask `scrollback_pill_reach`.

`kettle-render`'s `scrollback_pill_tests` pin the button and the "Start of kept
history" label as resolved geometry and colours, never glyph pixels: the key
hint shown, dropped and rebound; each state's fill, edge and label floors on
every bundled theme; the quads the painter emits at 1x and 2x; the label's
condition, including a live prompt after Clear Scrollback and one line below
the top, from a real terminal as well; its English and Spanish text; its
clearance of the scrollbar and the button; the edge over a translucent window
(opaque, 0.99, 0.86, 0.7 and 0.43, with and without macOS's backdrop lift);
and the macOS and portable chords shaped in the bundled face, ending inside
the button. `headless_tests::a_scrolled_back_pane_paints_its_jump_button_and_kept_history_label`
samples the fill, edge and rule in rendered frames, away from any glyph, and
`headless_tests::the_painted_chord_ends_inside_the_jump_button` reads the chord
the painter shaped. Both skip on a host with no GPU adapter unless
`KETTLE_REQUIRE_GPU` is set, which turns the skip into a failure, as
`KETTLE_REQUIRE_AUDIO` does for the sound tests.
`kettle-ui`'s `scrollback_indicator_tests` check that the pointer, AccessKit
and `ui_geometry` read those rects; that the "Viewing history" status is one
node that does not change between offsets, and that AccessKit's own hit test
over a scrolled-back pane never lands on it; that leaving the window ends a
press; and, with `App::area`'s `pane_area`, that the button and the label
stay out of the search bar at every window size and bar placement.
`accessibility_id_tests` checks that no two AccessKit ids collide.
Checked live with Orca in a private headless GNOME session on Ubuntu 26.04
(2026-11-14): Orca spoke "Viewing history" on the first Shift+PageUp from live
output, not on the two that scrolled further, and again on the first
Shift+PageUp after Ctrl+End returned to live output; AT-SPI showed one
`object:announcement` each time. VoiceOver and Narrator were not checked.

The renderer recovery tests include successful device creation on a backend
that failed while drawing, checking that another backend is tried first.
`python3 scripts/test-install-media.py` interrupts uninstall after each recovery
helper deletion and retries through installed helpers or a fresh package install.
`python3 scripts/perf/macos-compare-score-self-test.py` forces process identity
probes to time out during registration and after successful registration. It
verifies that the benchmark wrapper reaps a child that ignores SIGTERM on
timeout, payload completion, and a shutdown signal, preserving exit statuses
and removing the registry entry and completion marker.
Its `AppleWindowCleanupTests` executes the embedded AppleScript runner with all
native calls mocked. It checks that a returned window ID is logged and closed
when the post-launch PID query times out or fails, while a failed initial query
prevents launch. It also covers successful completion, malformed launch output,
and retained cleanup logs after a close failure. Run that class alone for a
process-free check; the full suite includes real child-process fixtures. The
Linux Fish CI job runs it alongside `ApplePayloadTests`.

`cargo test -j 2 --locked --offline -p kettle-core
search_tolerates_grid_commit_before_output_publication` uses the terminal's
commit hook to run a search after the grid mutex is released and before output
publication. It retains yielded forward/reverse regex work, rewrites the row
without changing its layout or generation, checks results against the new
cells, then verifies that the real publication helper invalidates the old token
and wakes once. It needs no PTY, GPU, sleeps or scheduler timing.
`cargo test -j 2 --locked --offline -p kettle-ui
output_frame_preserves_publication_after_cached_grid_reads` pauses frame
preparation with new grid text and the old generation, exercises the real link
cache, then drives the real publication helper with a no-text local parser
turn. The pre-fix order consumes the invalidation while retaining old links;
the fixed frame cutoff retains a retry. It also checks snapshot-reuse tags and
the late-wake/presentation recheck. This Unix fixture needs a local PTY, but no
GPU or control socket. The UI tests
`hover_generation_candidate_preserves_racing_output_as_pending`,
`pane_snapshot_reuse_fails_closed_on_output_layout_or_order_changes`, and
`stale_presented_output_wakeup_rearms_without_losing_a_race` protect the
corresponding frame/reuse/wake invalidation rules. See
[output generation and grid reads](../architecture/terminal-core.md#output-generation-and-grid-reads)
for the reader analysis. Finish with full `kettle-core` and `kettle-ui` tests and
Clippy for both crates with `--all-targets -- -D warnings`.

## Symbol shortcuts

`kettle-ui` keyboard regressions exercise imported `Ctrl+Plus` with a native
Shift/`+`/unmodified-`=` event. They also retain explicit Shift precedence,
letter chords, unshifted symbols and layout-specific punctuation. The control
API's keybind dispatcher has no unmodified layout character, so it does not
stand in for this native event check.

## Remote session reproduction

`cargo test -p kettle-remote` pins OpenSSH's last-`-F` precedence and final-`@`
login split, binding/tag selection, absolute client configuration paths and
PowerShell's `-ec`/`-NoExit` classification. The tests cover host-specific path
semantics on every native CI runner. Native `ssh -G` configuration-only probes
and PowerShell encoded commands can verify the client behavior without opening
an SSH connection or starting an interactive shell.

## Settings text and column layout

Settings text comes from `kettle-i18n`.
Use the existing focused suites while changing text, measurement, or clipping:

```sh
cargo test -p kettle-ui settings
cargo test -p kettle-render settings
```

UI tests cover translated labels, notes, footer text, and accessibility names.
Renderer tests cover column measurement, separate label/value clipping, category
hit targets, focused-row visibility, and notes in short panels.
The short-panel regressions include 284-pixel and 200-pixel surfaces.

For live acceptance, use the exact candidate and actual target GPU:

- [ ] Inspect Appearance, Behavior, and Graphics in both wide and narrow windows.
- [ ] Check the label/value gap, aligned values, active-category underline,
  long paths, wide characters, and long adapter names.
- [ ] Change blur/opacity and GPU settings. Confirm contextual notes disappear
  when irrelevant and pending changes keep neutral restart/new-window wording.
- [ ] Reduce height and scroll fields. Keep the focused row and both contextual
  and pending notes visible; footer clicks must stay inert.
- [ ] Check keyboard, mouse, Tab/Shift+Tab, and Vim navigation in each language
  affected by the change.

A previous appearance capture does not verify new settings text or layout.
Keep current native evidence with the change instead of carrying a historical
release's acceptance forward.

## Lua pattern fixture scheduling

The isolated pattern regression requires the expected work-limit error from
all five native call forms in each sandbox mode. Its four-second stalled-call
watchdog advances only when another required call has completed. A final
completion record and successful child exit are both required. The test reuses
one engine per mode, retains runaway-child cleanup, and bounds progress reads
to two bytes. Host scheduling time is not counted as extra pattern work.

## Quick terminal

Portable tests cover all five positions at multiple screen sizes and offsets,
percentage bounds, the show/hide/autohide/focus-return model, slide-in and
slide-out frames, turning around mid-slide, the motion gates in both directions,
no wakeups once a slide ends, config defaults and diagnostics, Settings reads and capture routing, CLI parsing
and activation serialization, including bounded Wayland desktop tokens. Activation transport tests resend a toggle with
its original launch ID and verify that it is applied only once. Pure key-mapping
tests cover the documented Carbon and X11 chords.

```sh
cargo test --locked --offline -p kettle-config -p kettle-ctl -p kettle-i18n -p kettle-ui -p kettle
cargo clippy --locked --offline -p kettle-config -p kettle-ctl -p kettle-i18n -p kettle-ui -p kettle --all-targets -- -D warnings
cargo clippy --locked --offline --target aarch64-apple-darwin -p kettle-ui --all-targets -- -D warnings
cargo clippy --locked --offline --target x86_64-unknown-linux-gnu -p kettle-ui --all-targets -- -D warnings
cargo fmt --all --check
```

Native macOS and X11 CI must compile their registration backends. With a live
desktop, verify repeated CLI/global/menu/palette toggles create one quick window,
focus returns on explicit hide, switching apps autohides without stealing focus,
tabs and splits keep their processes while hidden, monitor selection and all
five geometries work across mixed-DPI displays, the slide in and out start at
the toggle and turn around on a toggle mid-slide, and Reduce Motion disables
both under `reduce-motion = auto` while `reduce-motion = off` still slides.
Also check a taken hotkey, rebind/clear on reload, CapsLock/NumLock on X11,
window-list/cycling exclusion, English/Spanish Settings, and Wayland/Windows
desktop shortcuts. A GUI-free test run does not establish these native behaviors.

### Quick-terminal review regressions

The `review_quick_` tests exercise cold-launch identity with a Lua startup
`split_right`, real PTY splits and the production session snapshot/write path;
reopen after hide, repeated focus and autohide; move-before-resize placement
with a simulated 1x-to-2x scale change and animation disabled; physical Option
capture independent of terminal modifier filtering; and Settings capture,
config round trips and Carbon/X11 key mapping for shifted US punctuation.
Source guards bind these seams to App construction, session saving and the
existing reveal routes. They do not run a native event loop or register a live
global shortcut. The placement test runs portably, with logical-coordinate
assertions on macOS and physical-coordinate assertions on other platforms.

### Titlebar regression coverage

The `review_` tests in `kettle-ui` and `kettle-render` cover strips below two
pixels, configured tab minimum widths, startup policy ordering, and the exact
40-row startup surface at 1x and 2x scale. Recording-label tests use numeric,
literal-only, repeated-title and path formats, including raw-input and failure
notices. Bundled-font tests check 72-point title-editor input, hints, caret and
pointer slots; the offscreen renderer also compares painting with measurement.
Run them offline with `cargo test -j 2 --locked --offline -p kettle-ui -p kettle-render -p kettle-config --no-fail-fast review_`.
These checks do not replace native window sizing or live title-editor checks.

The `measured_startup_titlebar_` tests cover the hidden-window correction from
an estimated 28-point band to AppKit's measured 32-point band, unchanged and
smaller bands, either explicit grid axis, and default monitor fitting at 1x and
2x. A source guard requires both window constructors to correct once before
renderer sizing and the first reveal. Run them offline with
`cargo test -j 2 --locked --offline -p kettle-ui measured_startup_titlebar_`.
The portable `queued_macos_startup_resizes_preserve_the_corrected_grid` and
`macos_resize_filter_accepts_live_changes_and_precedes_layout` tests replay
queued sizes after the native window has already changed. They cover the
100x30 to 100x29 to 100x30 startup reflow at 1x, 1.5x and 2x, and require
current native resize events to remain eligible for layout. On macOS, the
default-window-size smoke must still report an initial and final 100x30 PTY,
no corrective grid changes and zero child-observed SIGWINCH signals; the
portable replay does not replace that native acceptance.
`macos_native_tab_resize_matches_live_view_instead_of_window_rectangle` also
covers automatic AppKit tabs, where the window-derived content rectangle is
taller than the live NSView frame. It requires the final view-sized event to
pass and stale view-sized events to fail at 1x, 1.25x, 1.5x and 2x, using winit's
logical-to-physical rounding and the native window's backing scale. Source
guards pin the live view query to the existing main-thread native borrow helper.
This portable check does not replace live native-tab, grow/shrink, minimize,
fullscreen or DPI acceptance.
`native_tab_exit_completion_resumes_without_a_later_frame_notification` replays
a held final resize and fullscreen completion after AppKit already restored the
saved frame, so no later frame notification is available. It covers differing
window/view rectangles at four backing scales, pending DPI changes and a missing
view. The old window-sized event leaves the surface suspended; the live-view
completion commits one layout and releases suspension. A source guard connects
the replay to the completion producer and its platform fallbacks. Native
fullscreen exit without a later resize remains a required live acceptance check.
For live caption and fullscreen coverage, run `just native-titlebar-smoke`
from an unlocked macOS desktop session with the smoke's required permissions.
Automatic AppKit-tab and DPI transitions, and fullscreen exit without a later
resize event, still require separate live checks. `just conformance-esctest`
checks terminal escape sequences; it does not verify native fullscreen
restoration.

## Cursor and selection regression checks

`kettle-render` covers 4.5:1 highlight ink, maximum-contrast fallbacks,
readable user-foreground precedence, dim/link/ANSI/indexed/truecolour text,
same-hue 3:1 focused fills on the default dark and light themes and every
bundled theme, and inactive fills across bundled themes: grey in the row and
per-cell fills, measured against a see-through background as shown, and
unchanged where nothing shows through; at see-through opacities from 99% to
30%, every bundled theme's focused fill keeps its side of the background and
its unfocused grey stays between them, 1.3:1 from the focused fill. Offscreen tests cover an unfocused
window's grey selection pixels, link and SGR decorations over selected fills;
link underlines over a focused or unfocused selection and over a search match, drawn in the highlighted text
colour at their resting weight; selected cells with their own background; one
selection fill kept across TokyoNight Night program backgrounds it separates
from, with fills of their own only where it does not; inactive split dimming;
steady hollow cursors and DEC cursor hiding. They report `C09_GPU_SKIP`
without an adapter.
`kettle-core` tests both copy policies against printed spaces, blank padding,
blocks, blank rows, wraps, tabs, wide cells, combining marks and byte caps.
`kettle-ui` and `kettle-config` cover selection modifiers, cursor live reload,
Settings round trips and the new key validation. Settings rows continue to use
shared `settings_layout` geometry for rendering, hit testing, AccessKit and
`ui_geometry`; these controls do not add an editable text field or IME anchor.

Run the four crate suites and `kettle-i18n` offline, followed by their
`cargo clippy --all-targets -- -D warnings` and `cargo fmt --all --check`.
Native acceptance still needs focus transitions, split cursors, Option/Alt-drag
and Shift-click on macOS/Linux, IME candidate placement and English/Spanish
Settings at narrow widths. Source and headless tests do not establish live
window or fluent-language acceptance.

### Paste safety and program clipboard feedback

Portable `kettle-ui` tests cover complete and unterminated ESC/CSI/OSC and C1
control strings, DEL, CRLF/CR/LF retention, UTF-8 safety, visible-control previews,
translated summaries, conditional fourth buttons, keyboard consent, and shared
hit-test/AccessKit geometry in narrow windows. OSC 52 notice tests cover per-pane
five-second throttling, Unicode counts, suppression, one-time read/write policy
messages and polite accessibility status. `kettle-config` tests the
`osc52-notify` boolean and control-character consent policy; `kettle-i18n` checks
the English and Spanish draft messages.

Run the full `kettle-ui`, `kettle-config`, `kettle-i18n` and `kettle-render`
suites and their all-target clippy checks. Live acceptance still needs a desktop:
paste text containing controls, navigate all four actions in English and Spanish,
verify screen-reader announcements and cancel focus, then issue allowed and
blocked OSC 52 operations in separate panes and dismiss the notices. Check
`kettle ctl ui_geometry` bounds against each painted button and notice. The
dialog has no IME caret; the notice overlays the terminal without moving its
IME position. Clipboard backend success/failure and native screen-reader speech
cannot be established by the portable model tests alone.


Link and hint UX has portable coverage in `kettle-core` (path context and
prefix-free codes), `kettle-render` (rest/hover/OSC 8 decoration in both
`link-underline` modes, including a mode change on a live renderer,
destination pill avoidance and elision, legend bounds), `kettle-config`
(`link-underline` default, values and typo report), and `kettle-ui` (hover
invalidation, translated gestures and legend actions, label placement, OSC 8
targets, AccessKit nodes, context menus, native menu model and palette
shortcuts).
`ui_geometry` reports `pane_statuses` and `hint_labels` with the projected
bounds; destination text is omitted from diagnostics. These overlays reserve
no terminal cells and leave pointer cell mapping and terminal IME geometry
unchanged. Native rendering, hand cursor behavior, screen-reader announcements
and Spanish layout still require live platform checks.

## Bounded session-output restore

`kettle-core::restore::tests` covers primary-screen capture during alternate
screen use, SGR (blink included) and wide/grapheme replay, control/hyperlink
stripping, per-pane line and row-byte caps, and content/divider/new-output
ordering. Cell-by-cell round trips in a 40-by-10 pane check the columns after
tabs, soft wraps onto rows of blanks, the tail of a row whose wrap scrolls, and
the blank a wide character leaves at the end of a row it did not fit.
In one-row, narrower and wider panes, restored rows match the saved pane
resized to the same width, in text, colours, width and soft wraps, and a
remote session's boundary keeps its lines through narrowing, widening and
eviction. `kettle-ui::session_content::tests` checks the serialized 8 MiB
cap, private round trips, corrupt and mismatched sidecars, unsafe controls,
removal, and, on Unix, that remote output stays out of the saved file when the
pane's width changes. Fixtures in `crates/kettle-ui/testdata/session-restore`
pin upgrades. `session::tests` loads a layout Kettle 5.9.0 saved and saves it
again byte for byte. The content tests check three things. A version 1 file
with three-field rows restores as the rows the current writer saves for the
same output. The version 2 fixture matches the writer byte for byte. Damaged
fixtures, unknown versions, rows of the wrong length and oversized version 1
files all fail closed.
Session writer tests cover output-disable cleanup. Config and Settings tests
cover defaults, bounds, both key spellings and persisted values. Run the full
`kettle-ui`, `kettle-core`, `kettle-state`, `kettle-config` and `kettle-i18n`
suites, plus clippy and format checks. Native CI must exercise platform-specific
private-file handling. Live acceptance still needs a graphical session: restore
styled CJK/emoji output, search and copy old rows, inspect the dated divider and
fresh prompt, and confirm geometry/IME and screen-reader positions agree.

System appearance regression coverage lives in kettle-config's default and
legacy-theme tests and kettle-ui's appearance, picker, Settings and native
material tests. kettle-config also holds the default light theme's foreground
to 7:1 and its ANSI text colours (slots 1–7 and 9–15) to 4.5:1 against its
background, pins the bundled TokyoNight Day to upstream's colours, and checks
that Kettle Day keeps TokyoNight Day's surfaces, darkens each text colour
without turning its hue, and credits its sources in its header. Portable
tests cover portal value/filter policy and macOS appearance selection; Linux
private-bus tests cover color-scheme snapshots,
SettingChanged and owner loss using the shared reduced-motion transport, and
the fallback to GNOME's `enable-animations` for a portal without
`reduced-motion`. Portable tests pin that a desktop with neither allows motion
and that only a pending first answer holds it back. Unix tests drive the local
GNOME read with `/bin/sh` stand-ins for `gsettings`: its parsing and output
cap, a `gsettings` its owner may not run (mode 0010) or that cannot start (a
missing interpreter) skipped for a working one later in `PATH`, a search that
runs again at the next refresh rather than keeping what cannot start, a
deadline and a stop that hold across the whole search, including a held
lookup in one `PATH` entry after which no other entry is looked at, an overrunning and a stopped read killed and reaped, a watch that follows
a change and is dropped mid-read without leaving a child or thread, a drop
that returns at once while the lookup is held and starts no child after it,
a held lookup that stops counting as pending once the first answer's time is
up, and a switch only GNOME itself reports holding motion back.
Native acceptance still requires light/dark switching on macOS and Linux
(Wayland and X11), including multiple windows, open overlays, custom side
palettes, material/titlebar contrast, IME, and OSC 996/2031 subscribers.

kettle-render checks that a live frame shows the configured background alpha,
as an offscreen capture of the same frame does, on PreMultiplied and
PostMultiplied surfaces. kettle-ui's native material tests check that blur
counts as unavailable only on a settled answer: not while a Wayland probe runs
or waits to retry, and not once it has found blur. Settings tests pin the
Window blur row's unavailable note in English and Spanish and check that the footer drops
the blur hint on the Window blur and Background opacity rows while blur is
unavailable; a source guard checks that the Settings projection passes the
window's blur state to both. Live acceptance still needs GNOME Wayland and X11
at 60% opacity with blur on, where the desktop shows through sharply and the
note appears, KDE Plasma on X11 and Windows 10, where the note appears, and
KDE Plasma on Wayland, where blur works without the note.

### Linux header bar

Portable `app::linux_titlebar_tests` cover 46 logical pixel single-row and 82
logical pixel two-row header geometry (46 px header row + 36 px full-width tab
row), one and many tabs, Row 2 full-width tab alignment with equal split dividers
across left/right/split/single/zero window-control layouts, window-control
names/actions and hit bounds in English and Spanish, resize edges/corners,
empty-space button routing, startup grids and winit feature drift. The existing
portal fixture also covers GNOME button-layout snapshots, live changes and owner
replacement on Linux. Renderer tests cover 34-point header button geometry,
rounded hover/pressed fills and 4.5:1 focused / 3:1 unfocused glyph contrast
across bundled themes. Header tests also cover narrow control lanes, localized
tooltips and ctl geometry parity, when the lone tab is drawn as the title,
presses on that title (drag, 400 ms double-click, window menu, ignored middle
press) beside two-tab presses in Row 1 and Row 2, and the leading `+` and Find
agreeing across hit tests, AccessKit and ctl at 1x and 2x with left-side
buttons. Renderer tests check that a lone title paints no tab surface, accent or
hover fill and keeps 4.5:1 focused and 3:1 unfocused against the header in
TokyoNight Night and Kettle Day, the header hairline's 1.5:1 floor and its
two-row divider + bottom lines running unbroken under the Row 2 pill tabs, the
`+` tooltip anchor, and that `≡` is drawn as a 16 by 16 point icon at every font
size, alongside GPU parity rendering of the two-row header (`gnome_two_row_header_renders_title_hairlines_and_inset_pills`).
`tab_strip::inset_pill_tests` checks title bar pills at 1x, 1.5x and 2x: all
four corners cut, clear of the band's edges, the accent inside the pill, the
separator's full width and colour, a translucent pill's surface quads cutting
the band exactly, dividers and the close hover chip inside the pill, enlarged
titlebar text staying clear of the pill accent, and plain
strips keeping band-high tabs; `titlebar_pill_accent_stays_clear_of_enlarged_title`
verifies this rendered in a 28-point titlebar at 1x and 2x.
Run the kettle-config, kettle-i18n, kettle-ui and kettle-render suites, then
host clippy with `--all-targets -- -D warnings`. The Linux CI matrix compiles
and runs the same suites on Linux, where the header code is built. Cross-clippy with
`--target x86_64-unknown-linux-gnu -p kettle-ui --all-targets` requires both Rust
std and a Linux C compiler/sysroot for native dependencies.

Live acceptance still requires GNOME/Mutter and KDE/KWin Wayland sessions:
check actual decoration negotiation, fractional scale, minimize/restore/close,
window menus, drag/double-click on empty space and on a lone title, one tab to
two and back, all resize edges, maximize/tile/fullscreen
transitions, inactive colors, localized tooltips, AT-SPI button activation,
IME candidate placement and startup rows. Exercise dropdowns, reorder, tear-off,
redock, tab close/activity/bell marks and config reload, plus X11 and borderless
fallbacks. Portable checks do not establish compositor or rendering acceptance.

Profile-cache regressions include a cached cycle target deleted before selection,
a failed read that preserves the active path and trust, and deletion after a
successful read while the exact prepared snapshot is consumed. Blocked-worker
coverage distinguishes pending from the first ready-empty completion, requires
that first completion to publish readiness, and retains the last completed cache
during later scans. Actual worker completions exercise additions, removals and
empty results while an open deep menu keeps its rows, actions, saved parent
anchors/highlights/scroll offsets, offscreen highlight, manual viewport and
typeahead. The palette keeps its opening profiles and exact query/caret/selection;
reopening takes the completed inventory. English and Spanish pending status is
non-action menu information or a persistent palette band outside ranked results.
Status wrapping uses the renderer's measured overlay advance and line height,
independent of terminal cell-width and cell-height scaling. Portable font-shaping
checks require each status line to fit its natural-font bounds; picker projections
also cover narrowed and shortened physical cells, narrow widths and long queries.
At short restored heights, the palette first drops supplementary key guidance,
then uses the compact pending translation if the full explanation cannot fit.
If even that band cannot fit beside the physical input header and one result,
it omits the visual band and replaces the decorative input prefix with Esc.
The full reopening explanation remains an accessible input description and polite
status. This constrained-height fallback preserves the query, caret, selection,
composition and ranked action indices; it does not insert ranked status rows.
Short-window cases include pending discovery at 360x120 with 0-, 24- and 46-pixel
top chrome and separate natural/scaled cell metrics. Standard-height pending
palettes retain the full status and Run/Select/Cancel guidance; ready-state
geometry is unchanged.
Portable checks cover native menu pending-to-empty modeling and captured-name
actions, plus palette keyboard/pointer index agreement; they do not prove AppKit
tracking or physical UI behavior. Ordinary resize/navigation coverage remains
separate. Required compilation, tests, source controls and native acceptance must
run on the changed source before it is accepted.

### Wayland GlobalShortcuts portal

`quick_terminal::portal` covers the portable mapping, repeat/lifecycle model,
Settings actions and EN/ES copy, unknown trigger descriptions, tokenless activation
routing and Wayland dimensions. The Linux fake uses zbus's in-process `Channel`
transport: no session bus, desktop connection or dialog is needed. It serves real
Request/Session/Registry/GlobalShortcuts interfaces, emits immediate responses on
returned paths, and covers activation, release, refusal, missing interface,
closure, cancellation without Response, stale signals, description updates and
configuration errors. Two child processes with different build labels exercise
one shared registration lock and takeover after owner exit.

The optional `scripts/check-quick-terminal-portal.py --execute --binary PATH`
starts a private bus and headless GNOME Shell. `--seed` preconfigures only private
dconf for the returning-shortcut path; omit it to exercise the private dialog.
Do not run these checks on your active desktop session. The script replaces the entire
environment, including HOME, XDG directories, XDG_RUNTIME_DIR, TMPDIR and
KETTLE_TEST_OS_CTL_DIR, and routes both D-Bus addresses to its private daemon.
It excludes systemd service activation. Its `--self-test` checks isolation without
starting any service; `just quick-terminal-portal-self-test` runs it in the gauntlet. The live fixture has not been run as part of implementation.

Within that fixture, load probes with its private environment.json and verify:

1. Settings text, keyboard Enter/Space, pointer activation, Delete-to-none, and AT
   action/value updates in English and Spanish. Verify GNOME v1 instructions;
   verify ConfigureShortcuts separately on a v2 native backend.
2. Focus another app, summon, dismiss, and summon the already-minimized quick
   window. Record both windows' focused and minimized states, including workspace
   changes. A first map receiving focus alone does not establish token acceptance.
3. Compare with a withheld-token negative control. Repeat with a tokenless backend;
   report focus/minimization refusal as a desktop limit rather than success.
4. Hold past a repeat delay greater than 750 ms and use slow autorepeat. Expect one
   toggle until release; exercise rapid distinct presses and autohide separately.
5. Cancel the private dialog, restart Kettle and verify no automatic second bind.
   Explicit retry must work. Change a nonempty preference while pending and check
   that no second dialog appears. Disable while pending and check that stale
   completion cannot restore registration; document any remaining provider dialog.
6. Close a portal session without dropping the service name; restart the private
   frontend; test queued activation followed by disable and takeover across builds.
7. Test monitor/scale changes, all saved Positions producing the same Wayland
   dimensions, 100% to smaller sizes, and no Kettle slide under either motion mode.
8. Inspect private logs for token disclosure without publishing the token. Count
   requests per session; one BindShortcuts is allowed per session.

GUI-free tests do not establish compositor focus, rendered Settings, accessibility
publication or backend dialog cancellation. Native GNOME/KDE checks remain required.

For recorded focus observations, `--verify-observations PATH` checks a JSON object
with `before`, `summoned`, `dismissed` and `withheld` states. The script's oracle
self-test gives the exact boolean fields; first-map focus alone fails it. This
validates the recorded assertions, not the provenance of captures or a real
compositor. Keep raw captures private and record matched conditions separately.

Compact macOS header regressions cover destination tear-off grips, joined
control hit boundaries and quads, menu origin through shell detection and
submenus, and localized accessibility names, shortcuts, popup state and screen
order. Plain-strip geometry and CPU quad guards retain their prior output.

`app/titlebar_tabs_tests.rs` covers title-bar tab strips on macOS (windowed
and fullscreen) at 1x, 1.5x and 2x, plus the two-row GNOME header tab row:
midline-centered layout inside symmetric end reserves (traffic-light inset and
trailing `+ ▾`, plus 24 pt drag lanes per side, without a Settings gear), the
asymmetric fallback on narrower widths before overflow, a centered lone macOS
tab standing for the window title, the drag lane kept in every width, count and
scroll state, the scaled minimum with `‹ ›` and `scroll-tabbar = false`, the
narrowing order (each side drag lane down to 8 pt, then a tab), the active tab
revealed on a new tab, Go to Tab, next/previous, a close, a resize and a scale
change while the wheel and arrows scroll freely, the hold after a close with the
pointer and what ends it, and hit tests, reorder targets, dock insertion, the
insert marker and the accessibility tree following the painted tabs. A seeded run
of 4000 random event sequences (new tabs at the end or after the current
one, closes from the keyboard and held pointer closes, Go to Tab, clicks,
scrolling, resizes, scale changes, the pointer entering and leaving) checks
that every event that moves the selection leaves the active tab on screen,
and the narrowing sweep checks, for any tab count, that the drag lanes give way
down to 8 pt per side before a tab narrows below the minimum. Run
`cargo test -p kettle-ui titlebar_tabs_tests`. The native-titlebar checker
asserts the same rules on the live `ui_geometry` (centered strip with split
drag lanes on macOS, even split, no Settings gear) and
`scripts/test-native-titlebar.py` pins them with fixtures. Run the
native-titlebar Python self-test for the joined-control and centered-lane
fixtures. GPU, live fullscreen reveal, window dragging, double-click
preferences and VoiceOver require their native runner; CPU tests alone do not
verify those interactions.

### Settings hierarchy regressions

Settings tests cover both bundled platform font sizes (13 and 14), independent
font-size changes, English/Spanish, 640/1280/1600 widths and backing scales 1/2.
`settings_hierarchy_tests` exercises sticky headings, the exact short-panel
heading boundary, overflowing notices, paired hint wrapping, theme cache
invalidation, adjacent-surface contrast and joined Reset geometry. A portable
font test verifies bundled bold advances; the cold-open renderer test checks
that Settings loads bold before any styled terminal output. A missing GPU
adapter is reported explicitly by that renderer test.

`hierarchy_tests`, `hierarchy_geometry_tests` and the Settings accessibility
tests verify all grouped catalogues, moved-key actions, row-based heading
bounds, hidden rows and editor membership. `scripts/test-capture-ui-states.py`
checks ctl group first-row associations and non-overlapping heading bands.
Keep semantic regression evidence by reverting the relevant behavior while
retaining its types and tests, observing the targeted assertion failure, then
restoring and rerunning. A compiler failure is not regression evidence.

Refresh Linux Settings PNGs only from reviewed CI artifacts. Native captures,
Orca and VoiceOver still need their native runners; portable layout and AX
projection tests do not establish native visual or speech behavior.
