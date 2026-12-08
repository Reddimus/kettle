# Test coverage

Part of the [Testing overview](../TESTING.md). What the unit, integration, drift-guard and vendor tests cover, the selection and replay harness, and the diagram gate.

## What the tests cover

The source is the coverage index. Test names state their contract.
Use the current test list instead of a count copied into documentation:

```sh
cargo test -p <crate> -- --list
cargo test -p kettle-core --lib -- --list
cargo test -p kettle-config --test documented_examples_parse
```

The first two commands list tests after Cargo prepares the test targets.
They can build code. Use source searches when you only need to inspect coverage:

```sh
rg -n '#\[test\]|#\[cfg\(test\)\]' crates/kettle-core/src
rg -n 'selection|scrollback|replay' crates/kettle-core/src/term.rs
rg --files crates/kettle-render/tests
```

Read the owning module and nearby tests before changing a behavior.
Unit tests usually live in the same Rust file as the implementation.
Larger suites use child test modules; integration tests live under `tests/`.
The table lists main homes, not every test file.
All paths below are relative to the repository root.

| Crate | Main test homes | Main boundary |
| --- | --- | --- |
| `kettle-vt` | `crates/kettle-vt/src/`, `crates/kettle-vt/tests/escape_prefix.rs` | Escape extraction, images, private protocols |
| `kettle-core` | `crates/kettle-core/src/term.rs`, `crates/kettle-core/src/`, `crates/kettle-core/tests/` | Grid, PTY lifecycle, selection, search, recording |
| `kettle-config` | `crates/kettle-config/src/`, `crates/kettle-config/tests/` | Parsing, defaults, keybinds, documented examples |
| `kettle-media` | `crates/kettle-media/src/`, `crates/kettle-media/tests/` | Bounded wire protocol, worker client, video sniffing |
| `kettle-media-worker` | `crates/kettle-media-worker/src/`, `crates/kettle-media-worker/tests/` | Process boundary, playback, native audio |
| `kettle-media-native` | `crates/kettle-media-native/src/`, `crates/kettle-media-native/tests/` | Decoders, sandboxing, audio output |
| `kettle-media-render` | `crates/kettle-media-render/src/`, `crates/kettle-media-render/tests/` | Raster, SVG, Mermaid, PDF, hostile inputs |
| `kettle-render` | `crates/kettle-render/src/geometry.rs`, `crates/kettle-render/src/*_tests.rs`, `crates/kettle-render/tests/` | Text, geometry, GPU pixels, menus |
| `kettle-ui` | `crates/kettle-ui/src/app.rs`, `crates/kettle-ui/src/app/`, `crates/kettle-ui/src/` | Input routing, windows, settings, control actions |
| `kettle-i18n` | `crates/kettle-i18n/src/`, `crates/kettle-i18n/tests/` | Locale selection and catalogue/build rules |
| `kettle-state` | `crates/kettle-state/src/` | Private state and filesystem policy |
| `kettle-ctl` | `crates/kettle-ctl/src/`, `crates/kettle-ctl/tests/pipe_instances.rs` | Local IPC, framing, permissions, liveness, the published JSON Schema |
| `kettle-update` | `crates/kettle-update/src/`, `crates/kettle-update/tests/` | Trust root, manifests, archive/update boundaries |
| `kettle-remote` | `crates/kettle-remote/src/` | Process ancestry and remote-session detection |
| `kettle-test-support` | `crates/kettle-test-support/src/`, `crates/kettle-test-support/tests/` | Shared fixtures, source scans, MSRV drift |
| `kettle` | `crates/kettle/src/`, `crates/kettle/tests/` | CLI, exec, MCP, source identity, native preview |

The `search_input` tests in `kettle-ui` alternate navigation and highlight
scans within one long wrapped line, including zero-width regex matches, and
check that output invalidates saved highlight offsets. They need no window or
GPU. In `kettle-core`, `shell_probe::cleanup_tests` uses a controllable child
on every platform to cover failed termination, polling errors, bounded cleanup,
and eventual background reaping. The Windows pipe tests still require a native
Windows runner.

The control-client cancellation-retirement test cancels only after its peer
has read the request. It checks both local refusal of a second request and
server-observed closure. A timer started before the call can cancel before any
bytes are written, which correctly leaves the connection usable and does not
exercise retirement.

The remote reconnect tests run offline without a remote daemon or cluster:

```sh
cargo test -j 2 --locked --offline -p kettle-remote reconnect_
cargo test -j 2 --locked --offline -p kettle-remote connection_environment_preserves_absence_and_rejects_incomplete_data
cargo test -j 2 --locked --offline -p kettle-remote reads_connection_environment_after_exactly_argc_arguments
cargo test -j 2 --locked --offline -p kettle-remote environments_share_the_scan_budget
cargo test -j 2 --locked --offline -p kettle-remote the_final_argument_area_read_obeys_the_scan_deadline
cargo test -j 2 --locked --offline -p kettle-remote deleted_client_fixture_has_no_descendants
cargo test -j 2 --locked --offline -p kettle-ui remote_reconnect_
cargo test -j 2 --locked --offline --manifest-path vendor/Cargo.toml -p portable-pty --features serde_support
cargo test -j 2 --locked --offline -p kettle-remote
```

`reconnect_refuses_unavailable_client_environment`,
`reconnect_falls_back_from_deleted_executable`, and
`reconnect_preserves_multicall_client_invocation` cover the three reconnect
regressions. Native Linux/macOS subprocess probes read the client's environment
through procfs or KERN_PROCARGS2, and portable fixtures cover filtering,
explicit absence, size limits, malformed values, relative connection paths,
and debug redaction. The macOS tests reject unreadable and SIP-redacted
captures. Both environment parser fixtures use Unix path semantics on every
host. Linux and macOS tests cover multiple clients sharing the aggregate byte
ceiling; a macOS clock fixture covers expiry during the final argument-area
read. Native capture also remains available from the snapshot after the client
exits. Linux exercises a running executable replaced on disk with bare `ssh`
as its invocation, while portable Unix fixtures cover replacement resolution
and preserved `argv[0]`. The copied test-binary fixture blocks on an open
pipe without spawning helpers; a Linux/macOS regression checks that it creates
no descendants and still matches SSH detection. The UI
PTY probe checks the captured environment and original invocation in both a
split and an empty mux, without a window or GPU.
`remote_reconnect_replays_preserve_environment_and_invocation` repeats the
probe after duplicate pane/tab, split, undo-close, and a live tab move, then
checks another replay from each result. The probe starts its success marker on a
new PTY line so serial test-runner progress labels cannot split it across rows.
Failure diagnostics retain at most 4096 viewport characters, PTY read progress,
and the unreaped owned-child exit status before teardown. Session round-trip tests
`remote_reconnect_session_restore_falls_back_to_configured_shell` and
`remote_reconnect_environment_session_restore_omits_private_values` verify
shell fallback for invocation-only and environment-only settings and ensure
private values stay out of JSON. A separate UI regression
checks that an unavailable environment routes to the existing failure notice
without creating a pane. Ignored probe functions run only as subprocess fixtures. Native branches run on their respective CI hosts;
a macOS pass does not verify procfs or Windows. Windows keeps its existing
environment behavior.

The graphics decode accounting regressions run with
`cargo test -j 2 --locked --offline -p kettle-vt transient_ -- --nocapture`.
The maximum-transmission tests feed a 96 MiB Kitty upload that inflates to
the 64 MiB cap and decodes a 4096x4096 RGBA image. Extractor cases exercise
1-byte, 4 KiB and maximum-size protocol chunks, plus seven 11 MiB chunks,
a 15 MiB chunk and the remainder. The final sequence decodes while its lease
is still live. The synchronized case queues the entire maximum upload before
replaying it with a full 16 MiB final sequence; it verifies saved-buffer reuse
with a peak of 192,937,970 bytes, four bytes above the immediate path.
`deferred_graphics_replay_` tests check protocol parity, terminators, and
preservation of an unrelated partial PTY sequence and graphics deferral.
Each maximum-upload case prints and asserts the transient high-water charge,
verifies idle-terminal admission, and releases all leases. The 1-byte case
processes about 100 million APC sequences and takes substantially longer.
`chunked_upload_segments_never_move_and_are_charged` checks stable segment
addresses and exact capacity charges. `segmented_` tests cover base64 quartets,
whitespace and padding across segment boundaries.
Other cases cover a full terminal while a second terminal decodes under
the same process account, failed decode/growth rollback, shared query/staging
ceilings, and iTerm2's bounded base64 stage. These are CPU accounting checks;
they do not require a GPU or live UI.

The `video_frames` tests in `kettle` that publish a sheet change the output's
name between its check and its publication: the video, another file, a folder
or a link moved onto it, or the old sheet removed; one puts another file under
the sheet's own private name instead. Each runs once with the
system's own steps (the Linux and macOS exchange, the Windows move aside) and
again with the exchange, the exclusive rename and the hard link taken away in
turn, so the move-aside fallback runs on all three CI runners and the
hard-link fallback on Linux and macOS (Windows has none, and its link case is
skipped). The steps are taken away inside Kettle, not by a filesystem that
lacks them: which error numbers count as a missing step is tested on its own,
and no test mounts such a filesystem. The ordinary-overwrite test also
asserts which step ran, and so fails on a Linux or macOS temporary directory
whose filesystem has no exchange. A Linux and macOS test changes the name
again between the two exchanges.

### Placement depth, screenshot retirement, and resize capture

`kettle-core`'s `anonymous_relative_depth_admission_uses_its_own_parent` and
`relative_replacement_preserves_anonymous_descendant_depth` exercise anonymous
relative placement admission and replacement. The shell-backed column-reflow
capture test runs only on Unix; `local_column_reflow_invalidates_active_and_finished_capture_without_a_shell`
checks the same invalidation through the local geometry commit on every platform.

`kettle-render`'s `idle_ticks_retire_failed_worker_charges_without_new_screenshot_admission`
uses a controlled completion callback and real budget reservations. It checks that
idle ticks keep polling until both charges retire, even while a retry cannot be
admitted. `idle_gpu_ticks_retire_a_screenshot_after_worker_startup_failure` checks
actual queue completion without mapped uploads or another submission; it skips
when no GPU adapter is available. A source guard pins polling and its next wake
to the UI tick, independent of frame visibility and screenshot admission.

### Drift guards and source scans

Some contracts cross files or cannot be exercised cheaply in every unit test.
Source-scan tests pin the production call path in addition to helper behavior.
A helper test alone cannot show that the UI still calls that helper.

Examples worth finding before a refactor:

- `crates/kettle-config/tests/documented_examples_parse.rs` checks documented
  configuration examples against the real parser.
- `crates/kettle-config/tests/docs_text_action_examples_parse.rs` checks
  documented text-action examples.
- `crates/kettle-config/tests/harness_action_names_resolve.rs` scans smoke
  scripts for literal action names and resolves them through production rules.
- `crates/kettle-ui/src/app/ui_text_drift_tests.rs` scans user-visible text
  sinks so new English literals do not bypass the translation catalogue.
- `crates/kettle-i18n/tests/build_gates.rs` checks catalogue/schema failures.
- `crates/kettle-test-support/tests/msrv_consistency.rs` keeps the declared
  Rust floor aligned with its CI job and related toolchain settings.
- `crates/kettle-test-support/tests/independent_hazards.rs` checks that
  test-only source cannot satisfy a production source guard.
- `crates/kettle-test-support/tests/gpu_indirect_calls.rs` fails when code in
  `crates/` or `vendor/` names an indirect wgpu draw or dispatch, which
  Kettle's instances no longer validate. It fingerprints the published
  wgpu-hal files implementing that API and fails if their paths or bytes change.

Core and UI also pin lifecycle ordering, nonblocking teardown, input routing,
and redraw paths with source guards near their behavioral tests.
Use `rg -n 'source_guard|production_source|drift' crates` to find them.
When moving a function, read the guard's invariant before changing its matcher.
Do not make the scan pass by letting it match its own assertion or a comment.
Keep a behavioral regression when the contract can be exercised directly.

The renderer's `production_source()` joins `lib.rs` and its extracted modules,
stripping test-only items from each file before joining. Its existing test
modules stay at the crate root to preserve test names. The UI text-sink guard
also scans each extracted renderer file; extend both source lists when moving
production code into another module. Function-order guards bound a method by
its closing brace so moving the following method does not widen their scan.

The tracked audit protects repository files rather than runtime behavior.
It checks path/case collisions, object identity, text hygiene, TOML/JSON,
local Markdown targets, and bounded font/image structures.
Its ledger is `target/diagnostics/tracked-files-audit.json`.
For staged release checks, the underlying script also accepts
`--require-clean-index`:

```sh
python3 scripts/audit-tracked-files.py --require-clean-index
```

### Features and separate workspaces

A workspace build unifies features. It can hide a core crate that accidentally
uses an optional dependency without declaring the feature.
That is why the gauntlet lints `kettle-core` alone with default features.

The media stub worker and panic injection are test-only feature legs.
Run `just media-protocol-test` after changing their boundaries.
Do not enable those features in a shipped binary to make a test pass.

`cargo test --locked --offline -p kettle-media --lib exit_grace` models a
caller resuming after an observed worker exit's grace period with a reply
already queued. The tests backdate the recorded exit without sleeping and
check clean versus crashing exits, missing events, deadlines and cancellation.

The fuzz workspace has its own manifest and lockfile.
The vendor validation workspace also has its own manifest and lockfile.
Root workspace tests do not run those package-owned suites.
Use the recipes below rather than assuming `cargo test --workspace` covers them.

### Vendor coverage

[vendor/README.md](../../vendor/README.md) describes the retained patches.
`just vendor-check` combines `vendor-parser-check`, `vendor-pty-check`, and
`vendor-clipboard-check`.
The parser gate tests and lints `vte` with `ansi` and `alacritty_terminal`.
In `alacritty_terminal`, `term/reader_tests.rs` compares the readers that walk
history (copy, regex search, bracket, semantic and line searches, vi motions)
with their versions from before they read rows through `grid/rows.rs`, kept in
`term/search/legacy.rs`, on random output. Its ignored `reader_timings` test
times both versions over 100,000 lines; run it with `cargo test --release
--manifest-path vendor/Cargo.toml -p alacritty_terminal reader_timings --
--ignored --nocapture`.
Kettle's own history readers in `kettle-core` (search chunks, row and
logical-line text, screen-reader output, hints, links, session save and reflow
boundaries, the control API scrape and byte counts, command marks) are checked
the same way: each module's `legacy_readers.rs` keeps its version from before
it read rows through `grid/rows.rs` and compares the two on the random
terminals of `reader_tests.rs`, and `readers_do_not_index_rows` (with
`kettle-ui`'s `ctl_and_hint_labels_do_not_index_rows`) fails if production code
indexes a row again. Time both versions with `cargo test --release -p
kettle-core reader_timings -- --ignored --nocapture --test-threads=1`.

Cold scrollback storage and lazy column-change reflow (`alacritty_terminal`'s
`grid/cold_store_tests.rs` and `grid/cold_tests.rs`) run in `just
vendor-parser-check`:

- **Differential test (`differential_lazy_reflow_matches_oracle`).** Drives two
  full `Term` instances on identical randomized and scripted sequences (one with
  the uncompacted ring oracle, one with `ColdStore`, hot rings of 1 to 8 rows,
  and block/segment caps from one cell up) and compares every row cell for cell,
  `history_size`, `history_origin`, `display_offset`, cursor, saved cursor, OSC
  8 link charge, promotion bounds, and decode-cause counters after every step.
  The default CI budget runs 48 seeds x 200 steps; raise it for long sweeps with
  `COLD_MODEL_SEEDS=5000 COLD_MODEL_STEPS=200 cargo test --locked --release
  --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib
  grid::cold_tests::differential_lazy_reflow_matches_oracle -- --exact
  --nocapture`.
- **Small-history memory (`history_never_costs_more_than_without_the_store`).**
  Measures heap bytes line by line from 1 to `H + 200` lines of `seq` and
  100-character output at 190 columns with and without `ColdStore`, asserting
  the store stays within its 1 KiB fixed overhead.
- **Performance-lane scaling and ceiling tests (ignored by default).** Run in a
  release build with `-- --ignored --nocapture --test-threads=1`:
  - `cargo test --locked --release -p kettle-core --lib
    term::compact_history_tests::scrollback_scaling_10k_100k_1m -- --exact
    --ignored --nocapture`: measures print time, history memory
    (`ColdStore::stored_bytes` + hot ring), and `crate::search::search` at
    10,000, 100,000, and 1,000,000 lines, asserting growth exponents under
    `1.1`.
  - `cargo test --locked --release --manifest-path vendor/Cargo.toml -p
    alacritty_terminal --lib
    grid::cold_tests::bench_corpus_bytes_per_line_ceilings -- --exact --ignored
    --nocapture`: checks all 20 corpora from
    [scrollback-compaction.md](../design/scrollback-compaction.md) section 7.2 at
    100,000 lines and 120 columns under `Caps::PRODUCT` against `+20%`
    bytes-per-line ceilings (with a 5.0 B/line floor for `combining`'s fixed
    per-block metadata).
  - `cargo test --locked --release --manifest-path vendor/Cargo.toml -p
    alacritty_terminal --lib grid::cold_tests::bench_cold_pass_1m_and_10m --
    --exact --ignored --nocapture`: times `ColdStore::reflow` (120 to 77
    columns) at 1M lines and ten distinct physical copies (10M lines) across
    all six section 7.3 corpora, asserting `<= 50 / 500 ms` for text (`c31`,
    `log100`, `source`, `cjk`, `deccara_wide`), `<= 300 / 3,000 ms` for
    `emojiseq`, and `0/0` ordinary decodes.
  - `cargo test --locked --release --manifest-path vendor/Cargo.toml -p
    alacritty_terminal --lib grid::cold_tests::bench_filler_1m_grid_width_change
    -- --exact --ignored --nocapture` and
    `grid::cold_tests::bench_1m_grid_width_change_decode_causes`: verify
    full-grid 1M-line width changes stay under 50 ms, decode zero ordinary cold
    lines, bound carry decodes to overlapped blocks, bound irregular decodes to
    the irregular run plus its following line, and bound widening promotion to
    `lines + H`.
The PTY gate uses `serde_support` for compatibility with serialized builders.
The clipboard gate runs display-free Linux URI-list tests, then the X11 INCR
paste test under `xvfb-run` when xvfb-run and xclip are installed. Other hosts
check formatting for that patch. `kettle-ui --test clipboard_transfer` also
exercises the default image/file acquisition bounds with scripted correctly
typed INCR chunks (byte ceiling and absolute deadline). Its
`default_paste_x11_owner_cannot_renew_media_incr_forever` test drives the actual
arboard image/file acquisitions against an unterminated, correctly typed X11
owner; run it with `KETTLE_X11_CLIPBOARD_TEST=1` on a private X server. The
clipboard gate runs it under `xvfb-run`; macOS and Windows cannot execute it.
`cargo test --locked --offline -p kettle-ui clipboard::tests` covers display
backend selection, off-thread native operations, distinct CLIPBOARD/PRIMARY
contents, PRIMARY routing with an injected clipboard-only provider and platform
fallback, PRIMARY support that appears and goes while the worker runs,
cap/deadline errors, stale-reply isolation, initialization failure, the
files-text-image order on a format-at-a-time clipboard, `paste-files = off`,
native files and images without arboard, and that the Wayland path adds no
dependency. They also cover the worker thread macOS and Windows ask their
clipboard on, with an injected late owner: the caller has its timeout at the
deadline, a store queued meanwhile is served after the stalled load, and a
paste past its deadline asks for no further format. On macOS,
`a_late_macos_pasteboard_owner_cannot_hold_the_ui_or_reorder_osc_52` runs the
load and the queued store against a real lazy owner: an `osascript` process
that promises text on a private, uniquely named pasteboard and provides it only
when let go. It does not touch the system pasteboard, so it runs everywhere.
`a_macos_paste_takes_the_answer_a_late_pasteboard_owner_gives` makes a user
paste against the same owner: the window waits two seconds, the owner's later
answer is still the paste's, and an OSC 52 store queued meanwhile is served
after it. Portable tests cover the same late answers with injected owners
(`a_users_read_takes_an_answer_that_comes_after_the_window_stopped_waiting`,
`a_clipboard_that_takes_late_answers_leaves_a_slow_paste_to_come_later`), and
`a_late_read_dropped_while_queued_is_never_asked_for` shows a paste the user
stopped waiting for is not asked of the owner, and
`a_paste_nobody_waits_for_asks_for_no_further_format` that one already taken
stops between formats. `a_preview_reads_the_clipboard_under_one_deadline`
holds a worker preview to one deadline across its file-list and text reads,
and `a_caller_thread_preview_keeps_reading_text_when_the_file_list_times_out`
keeps the X11 caller-thread preview reading text when the file list times
out. In `app`,
`the_paste_chord_in_every_modal_field_says_why_the_clipboard_gave_nothing`
drives `Cmd+V`, `Ctrl+V` and their Shift forms through the shared editor of
every modal field against a clipboard that times out or holds too much text;
`a_late_clipboard_answer_reaches_the_modal_field_that_asked_for_it` and
`a_late_terminal_paste_goes_only_where_the_keyboard_still_is` check where a
late answer goes and that moved-destination drops report timeout or stay
quiet on an empty clipboard; on Unix
`a_late_broadcast_paste_goes_only_to_the_panes_it_was_asked_for` switches the
active tab under a Tab broadcast and widens the scope, and the answer goes
nowhere, and `input_in_a_broadcast_peer_window_drops_a_waiting_group_paste`
drops a waiting group broadcast when another window in the group gets input.
`typing_drops_a_paste_still_waiting_for_the_clipboard`,
`assistive_edits_and_focus_drop_a_paste_still_waiting_for_the_clipboard`,
`paste_chord_in_a_modal_does_not_join_a_pane_wait`, and
`wheel_delta_nonzero_distinguishes_scrolling_from_zero_phase_end` say
which keys, scroll events, and assistive-technology requests stop the wait
(a key that pastes into the same target joins it, and
`the_paste_chord_joins_a_wait_only_where_it_pastes` limits the
bare chord to text fields),
`user_pastes_can_wait_for_the_clipboard_and_input_drops_the_wait`
that every paste entry point and input handler, including scroll wheel and
the control plane's UI keys, is wired to them, and
`the_copied_rows_of_a_context_menu_read_the_clipboard_once` that
Shift+right-click reads the clipboard once. On Windows CI,
`a_stalled_windows_clipboard_owner_cannot_hold_the_ui_or_reorder_osc_52` runs
the same check against a real delayed-rendering owner, a message-only window
in the test process. It replaces the desktop clipboard, so elsewhere it runs
only with `KETTLE_WINDOWS_CLIPBOARD_TEST=1`. `wayland::offer::tests` drive the
Wayland negotiation against a loopback source, a thread in the test process
and no real clipboard: the type
table (text and image, image alone, local, remote and malformed file lists,
`x-special/gnome-copied-files`), `paste-files = off` against the text copy of
the paths, each read's cap against a source that never ends, a stalled source
against the deadline, and reading and writing a PRIMARY channel. They run on
macOS too. The vendored arboard `file_uri_list` tests cover the local,
foreign and malformed classes, and the Xvfb test reads a `localhost` URI
from an X11 clipboard owner. `paste_image::source_tests` cover the PNG header read, the decode
limits against an oversize header and a decompression bomb, re-encoding, and
the `0600` file in its `0700` directory. On Linux, `wayland::native::selection`
tests cover a bridge without the primary-selection protocol. These tests do
not exercise a compositor; the live check below does.

On a Linux native runner, build and run the full `kettle-ui` suite and clippy.
In a disposable GNOME Wayland session with XWayland disabled, verify text copy
and paste in both directions with another native application, OSC 52 CLIPBOARD
policy and ordering, and search/modal paste. Check large and stalled selections.
With `DISPLAY` unset, so that arboard cannot start, set the session's clipboard
with `wl-copy --type image/png` and `wl-copy --type text/uri-list` and paste
each: the pane receives the quoted path of a `kettle-paste-*` PNG and the quoted
file paths. Set PRIMARY with `wl-copy --primary` and middle-click, then select
text in Kettle and read it back with `wl-paste --primary`. Repeat on private X11
and XWayland to check automatic selection copy, middle-click PRIMARY, and OSC 52
PRIMARY policy and ordering. On a compositor without the primary-selection
protocol and without XWayland, direct PRIMARY requests are unavailable and must
not alias CLIPBOARD. No live Wayland result can be inferred from a macOS suite
pass.

The trigger tests include DECSTBM rows 2-5, upward and downward retained-row
movement, and eligibility after an old match scrolls out.

CI runs parser patches on Linux and portable-pty on all three native hosts.
Only Windows executes its ConPTY-specific code.
Only Unix executes its descriptor and process-group paths.
A local vendor pass covers only the current platform.

The PTY descriptor regressions run a separate harness process so lowering
`RLIMIT_NOFILE` cannot affect concurrent tests. They open a non-close-on-exec
descriptor at 5000 (or the highest usable lower number), lower the soft limit
below it, and execute a child that verifies `fcntl(F_GETFD)` returns `EBADF`.
Another forced-fallback case lowers both the soft and hard limits below the
open descriptor. On macOS, setup caps the raised soft limit by
`kern.maxfilesperproc` before calling `setrlimit`; a portable calculation test
covers an unlimited hard limit with a 10240 kernel ceiling.
Both normal cleanup and a test-only forced fallback run: Linux's fallback
enumerates `/proc/self/fd` in the child with raw `getdents64`, while macOS's
fallback walks to the parent-read `kern.maxfilesperproc`, independently of
lowered process limits. Synthetic directory-record tests run on every Unix
host; the Linux enumeration itself requires the native Linux vendor gate.
On any other Unix the spawn is refused. Linux and macOS hosts run
`a_unix_without_a_complete_descriptor_sweep_gets_no_bound`, which pins that
the function the generic branch returns gives no limit-derived bound; whether
that branch calls it is checked only by
`spawning_is_refused_without_a_complete_descriptor_sweep`, which is built only
on such a Unix, and no gate builds or runs it. It was run on 2026-11-20 on
Linux with the Linux `cfg` in that file renamed so that Linux took the generic
path, where it passed, and failed with the previous code; no BSD has run it.

`cosmic-text` stays outside the vendor validation workspace.
The product build and audit cover it; renderer paragraph-separator tests cover
its patch. Consult the vendor README for its upstream validation notes.
Keep upstream formatting when editing a vendor patch.
Do not reformat unchanged vendor files to satisfy the root formatting gate.

## End-to-end harness: selection, copy and `.cast` replay

The terminal harness lives in
[crates/kettle-core/src/term.rs](../../crates/kettle-core/src/term.rs).
`harness()` constructs a real terminal grid without a PTY or child process.
`feed()` drives the processor; `feed_ex()` first drives Kettle's extractor,
then feeds pass-through bytes into the processor.
Use `feed_ex()` when the regression depends on extraction as well as VT state.
These tests need neither a desktop nor an authenticated client.

Run the selection and replay contracts:

```sh
cargo test -p kettle-core --lib selection_while_scrolled_reads_visible_row_not_active_screen
cargo test -p kettle-core --lib simple_drag_selection_while_scrolled_copies_visible_rows
cargo test -p kettle-core --lib replays_asciicast_v2_output_into_grid
cargo test -p kettle-core --test diagram_copy
```

Selection tests distinguish viewport coordinates from grid/history coordinates.
A scrolled viewport must copy the visible rows, not the active screen's rows.
The UI applies the display offset before constructing the grid selection.
Keep copy text and highlight geometry consistent after scrolling or resizing.

The `.cast` test parses asciicast v2 output events and replays their bytes.
It checks grid text and SGR state. The neighboring recorder round-trip test
also writes a trace through the real recorder before reading it back.
See [RECORDING.md](../RECORDING.md) for the recording format and user controls.

The `exec::` tests also exercise timeout and cancellation with a real locked
cast file. The dev-only `kettle-core/test-recording` feature supplies a
thread-scoped hook before the persistence worker's final flush. A 100 ms delay
checks that capture returns with a complete, newline-terminated trace and an
immediately available exclusive lock, without a finalization warning. A gated
flush checks that a stuck writer receives the two-second grace, then detaches
with a warning within that bound (plus scheduling tolerance). Subprocesses
capture stderr without redirecting handles shared by parallel tests. These
portable tests run on Windows CI too, where the active file lock blocks reads.

To turn an interactive failure into a regression:

1. Reduce the output to the bytes needed to show the fault.
2. Remove private paths, prompts, credentials, and unrelated session text.
3. Choose the smallest grid and history that still reproduce it.
4. Feed the bytes, including meaningful read boundaries.
5. Assert the resulting text, selection, style, reply, or bounded state.
6. Include a nearby negative case if the fix recognizes a special pattern.

Do not commit a private terminal recording as a shortcut.
A hand-authored trace is enough when only protocol bytes matter.
The diagram-copy fixtures live in
`crates/kettle-core/tests/fixtures/diagram-copy/`.
Their README explains the captures and expected copy projections.

This harness proves terminal state, not compositor presentation or clipboard
ownership. Use a live smoke for native input, desktop paste, window routing,
or pixel evidence. A real PTY regression remains necessary for lifecycle,
foreground process-group, EOF, and child cleanup behavior.

When diagnosing a replay failure, compare the raw output with the projected
grid first. Then check scroll offset, resize/reflow, and selection endpoints.
Avoid replacing exact expected text with a loose substring merely to get green.

## Diagram gate

`just mermaid-check` runs [scripts/check-mermaid.py](../../scripts/check-mermaid.py)
on Mermaid fences in tracked Markdown.
It renders them with Mermaid CLI 11 and Chrome/Chromium.
A parser error fails the gate.

List affected documents without rendering:

```sh
python3 scripts/check-mermaid.py --list
```

For a required local rendering check:

```sh
KETTLE_MERMAID_REQUIRED=1 just mermaid-check
```

Without required mode, missing npx or a browser prints a skip and exits
successfully. CI sets required mode on Linux.
`PUPPETEER_EXECUTABLE_PATH` or `CHROME_PATH` can select an installed browser.
The helper can fetch the CLI through npx, so plan for that dependency.

In sequence messages, escape a literal semicolon as `#59;`.
Inside quoted node labels, use `&quot;` for an embedded quote.
Keep labels short enough to read in the rendered document.
This documentation gate is separate from the media renderer's Mermaid tests.
The renderer checks journey/treemap label contrast against actual pixels,
authored-style output preservation, unchanged geometry and fonts, and fixed
canvases independent of the pane palette. Native card checks remain separate
from these portable rendering regressions.
