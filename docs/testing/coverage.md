# Test coverage

Part of the [Testing overview](../TESTING.md). Where each crate's tests live, drift guards and source scans, vendor coverage, the selection and replay harness, and the diagram gate.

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
[Feature regression checks](regressions.md) gives the filters for each
feature and where to add a new regression test.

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
  Kettle's wgpu instances do not validate.

Core and UI also pin lifecycle ordering, nonblocking teardown, input routing,
and redraw paths with source guards near their behavioral tests.
Use `rg -n 'source_guard|production_source|drift' crates` to find them.
When moving a function, read the guard's invariant before changing its matcher.
Do not make the scan pass by letting it match its own assertion or a comment.
Keep a behavioral regression when the contract can be exercised directly.

The renderer's `production_source()` joins `lib.rs` and its extracted modules,
stripping test-only items from each file before joining. The UI text-sink guard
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

The fuzz workspace has its own manifest and lockfile.
The vendor validation workspace also has its own manifest and lockfile.
Root workspace tests do not run those package-owned suites.
Use the recipes below rather than assuming `cargo test --workspace` covers them.

### Vendor coverage

[vendor/README.md](../../vendor/README.md) describes the retained patches.
`just vendor-check` combines `vendor-parser-check`, `vendor-pty-check`, and
`vendor-clipboard-check`. CI runs the parser patches on Linux and the
clipboard and PTY patches on all three native hosts. Only Windows executes the
ConPTY-specific code and only Unix the descriptor and process-group paths, so
a local vendor pass covers only the current platform.

The parser gate tests and lints `vte` with `ansi` and `alacritty_terminal`.
Code that walks history reads rows through `grid/rows.rs`. Both
`alacritty_terminal` (`term/reader_tests.rs`) and `kettle-core`
(`reader_tests.rs`) compare each reader except screen reader output on random
terminals with its version from before that change, kept in
`term/search/legacy.rs` and in each `kettle-core` module's `legacy_readers.rs`.
`readers_do_not_index_rows` (with `kettle-ui`'s
`ctl_and_hint_labels_do_not_index_rows`) fails if production code indexes a
row again. Their ignored `reader_timings` tests time both versions:

```sh
cargo test --release --manifest-path vendor/Cargo.toml -p alacritty_terminal reader_timings -- --ignored --nocapture
cargo test --release -p kettle-core reader_timings -- --ignored --nocapture --test-threads=1
```

Cold scrollback storage and lazy column-change reflow
(`grid/cold_store_tests.rs` and `grid/cold_tests.rs` in `alacritty_terminal`)
run in `just vendor-parser-check`.
[Compact scrollback storage](../design/scrollback-compaction.md#7-validation)
says what each test checks. CI runs the differential test on a fixed seed
budget; raise it for a long sweep:

```sh
COLD_MODEL_SEEDS=5000 COLD_MODEL_STEPS=200 cargo test --locked --release \
  --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib \
  grid::cold_tests::differential_lazy_reflow_matches_oracle -- --exact --nocapture
```

The performance-lane tests are ignored by default. Run each in a release
build with `-- --exact --ignored --nocapture --test-threads=1`:

```sh
cargo test --locked --release -p kettle-core --lib \
  term::compact_history_tests::scrollback_scaling_10k_100k_1m
cargo test --locked --release --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib \
  grid::cold_tests::bench_corpus_bytes_per_line_ceilings
cargo test --locked --release --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib \
  grid::cold_tests::bench_cold_pass_1m_and_10m
cargo test --locked --release --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib \
  grid::cold_tests::bench_filler_1m_grid_width_change
cargo test --locked --release --manifest-path vendor/Cargo.toml -p alacritty_terminal --lib \
  grid::cold_tests::bench_1m_grid_width_change_decode_causes
```

The PTY gate uses `serde_support` for compatibility with serialized builders.
Its descriptor tests run in a separate harness process so lowering
`RLIMIT_NOFILE` cannot affect concurrent tests. When the limit is lowered
below an open descriptor, the child's fallback sweep enumerates
`/proc/self/fd` on Linux and walks to `kern.maxfilesperproc` on macOS; any
other Unix refuses to spawn. No gate builds that refusal test
(`spawning_is_refused_without_a_complete_descriptor_sweep`); to run it on
Linux, change the Linux `cfg` in its file so Linux takes the generic path.

The clipboard gate checks formatting, runs the
[platform tests](../../vendor/README.md#arboard-361) and runs Clippy.
Linux also runs X11 INCR tests when `xvfb-run` and `xclip` are installed.
The Kettle side is in
[Clipboard and paste](regressions.md#clipboard-and-paste).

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
The dev-only `kettle-core/test-recording` feature adds a hook before the
recorder's final flush, for timeout and cancellation tests against a real
locked cast file.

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
