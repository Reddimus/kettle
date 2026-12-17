# Feature regression checks

Part of the [Testing overview](../TESTING.md). Where to add a regression test, and for each feature what its tests cover, how to run them, and what they leave to a native or live check.

## Adding a regression test

Test names are the index: list them with `cargo test -p <crate> -- --list` or
a source search ([Test coverage](coverage.md#what-the-tests-cover)). This page
gives a filter per feature instead of a line per test.

1. Reproduce the bug at the cheapest layer that shows it, in the owning crate
   next to the code:
   - Terminal state, escape sequences, selection, search and replay: the
     `kettle-core` [terminal harness](coverage.md#end-to-end-harness-selection-copy-and-cast-replay),
     with no PTY or window.
   - UI decisions, layout, hit tests and AccessKit nodes: `kettle-ui` fixtures
     that build window state without a native window, GPU or `App`. Assert on
     the shared geometry that painting, hit tests, AccessKit and `ui_geometry`
     all read, in English and Spanish.
   - Colours and pixels: `kettle-render` geometry and contrast tests, then
     headless pixel tests, which skip without a GPU adapter
     ([skips](gates.md#host-requirements-and-skipped-tests)).
   - Processes, pipes, PTYs and signals: a crate's `tests/` directory, or a
     child process when the test changes process-wide state.
   - Native windows, input and desktop services: a
     [live UI smoke](live-ui-smokes.md), otherwise a
     [manual check](manual-checks.md).
   - Scripts: the script's Python self-test.
2. Check that the test fails against the bug: revert the fix while keeping its
   types and tests, watch the targeted assertion fail, then restore it. A
   compile failure is not evidence.
3. Run the focused filter, then the full suite and
   `cargo clippy --all-targets -- -D warnings` for every crate you changed.
4. Report portable, native-runner and live results separately. A portable
   pass does not establish native rendering, input, focus, compositor,
   clipboard or screen-reader behavior, and one platform's pass says nothing
   about another's.

## Terminal core

- **Control-sequence stripping** (`kettle-vt::control`): every state and byte
  class, UTF-8 shielding and bounds, with a differential harness against the
  two former strippers kept as test-only snapshots and every chunk split.
  Run `cargo test -p kettle-vt control::`; the consumers' vectors run in the
  full `kettle-core` and `kettle` suites.
- **Graphics decode accounting**: Kitty and iTerm2 uploads up to the 64 MiB
  cap in chunks from 1 byte up, synchronized replay, and the transient
  high-water charge. Run `cargo test -p kettle-vt transient_ -- --nocapture`;
  the 1-byte case feeds about 100 million sequences and is slow.
- **Output publication**: a search or frame that reads the grid between a
  commit and its publication must see the new cells and keep the
  invalidation. Run
  `cargo test -p kettle-core search_tolerates_grid_commit_before_output_publication`
  and `cargo test -p kettle-ui output_frame_preserves_publication_after_cached_grid_reads`
  (Unix, local PTY). See
  [output generation and grid reads](../architecture/terminal-core.md#output-generation-and-grid-reads).
- **Session output restore** (`kettle-core::restore::tests`,
  `kettle-ui::session_content::tests`, `session::tests`): styled, wide and
  grapheme replay, wraps and resizes, caps, and private files. Fixtures in
  `crates/kettle-ui/testdata/session-restore` pin each saved format; add one
  when the format changes. Damaged and unknown files must fail closed. Live
  check: restore styled CJK and emoji output, then search and copy old rows.

## Processes, exec and MCP

- **MCP stdout on a real pipe** (Unix): `cargo test -p kettle regression_real_pipe_`
  and `cargo test -p kettle --bin kettle small_response` keep a slow reader
  alive and time out an unread pipe. Run them on both Linux and macOS, which
  take different write paths.
- **MCP results**: `cargo test -p kettle --bin kettle mcp` covers card-reason
  words, receipt privacy and older clients. `cargo test -p kettle --test mcp_stdio`
  drives the real server with a fixture control transport, including signals during an
  unfinished request. Neither proves native hook trust or rendered cards;
  check an adapter against captured native hook inputs, not the SDK's startup
  tool list.
- **exec and the MCP supervisor**: portable Unix tests (`exec::supervisor::`
  and `--test exec`) cover capture, cancellation, timeouts and reaping. Linux
  containment needs a native Linux runner with `setsid`, `sh`, `sleep`,
  procfs and pidfds; these tests fail rather than skip:

  ```sh
  cargo test -p kettle --test mcp_supervisor
  cargo test -p kettle --test exec exec_sigterm_and_sigint_follow_bounded_cancellation
  cargo test -p kettle adopted_scan_
  ```

  A cross `cargo check --target x86_64-unknown-linux-gnu` only compiles them;
  run the suite in Linux CI.
- **Build identity**: `cargo test -p kettle --test source_id --test build_freshness`
  checks GUI/worker identity and Cargo caching.
- **Media worker deadlines**: `cargo test -p kettle-media-worker continuous_due_frames_`
  runs child processes with a real 200 ms watchdog.
- **Video frame sheets** (`video_frames` in `kettle`): a sheet's name changes
  between check and publication. Each case runs once with the platform's own
  rename steps and again with each one taken away, so the fallbacks run on
  every CI runner. The overwrite test fails on a Linux or macOS temporary
  directory whose filesystem has no exchange.

## Remote sessions

`cargo test -p kettle-remote` covers OpenSSH configuration precedence, login
splitting, PowerShell classification, and reconnect: reading a client's
environment (procfs on Linux, `KERN_PROCARGS2` on macOS), its budgets, and
deleted or multicall executables. `cargo test -p kettle-ui remote_reconnect_`
repeats the PTY probe after duplicate, split, undo-close and tab moves, and
keeps private values out of session JSON. Native branches run only on their
own CI hosts: a macOS pass does not verify procfs or Windows. `ssh -G` and
PowerShell encoded commands can check client behavior without connecting.

## Clipboard and paste

- `cargo test -p kettle-ui clipboard::tests` covers backend selection, the
  worker thread and its deadline, separate CLIPBOARD and PRIMARY, caps, late
  owners and `paste-files = off`. The `app` tests check where a late answer
  goes and which input drops a paste still waiting.
- Real owners: the macOS test promises text on a private pasteboard, so it
  runs on any Mac. The Windows test's delayed-rendering owner replaces the
  desktop clipboard, so it runs on CI or with `KETTLE_WINDOWS_CLIPBOARD_TEST=1`. The
  X11 INCR test in `kettle-ui --test clipboard_transfer` needs
  `KETTLE_X11_CLIPBOARD_TEST=1` on a private X server; the vendor clipboard
  gate runs it under `xvfb-run`. `wayland::offer::tests` use a loopback
  source and no compositor.
- `cargo test -p kettle-core regression_clipboard_`: the clipboard journal's
  load limit and byte-budget eviction must latch reply loss.
- Paste safety: control strings in pasted text, the consent dialog and OSC 52
  notices (`kettle-ui`), and the `osc52-notify` key (`kettle-config`).

Live check on Linux, in a disposable GNOME Wayland session with XWayland
disabled and `DISPLAY` unset: copy and paste text both ways with another app;
set the clipboard with `wl-copy --type image/png` and
`wl-copy --type text/uri-list` and paste each (the pane gets the quoted path of
a `kettle-paste-*` PNG and the quoted file paths); set PRIMARY with
`wl-copy --primary` and middle-click, then select text in Kettle and read it
with `wl-paste --primary`. Repeat on X11 and XWayland for automatic selection
copy and OSC 52 PRIMARY. Without the primary-selection protocol and without
XWayland, PRIMARY requests must not fall back to CLIPBOARD.

## Window chrome and tabs

- **Tab strips and titlebars** (`review_`, `horizontal_`,
  `measured_startup_titlebar_`, `titlebar_tabs_tests`,
  `app::linux_titlebar_tests`, `tab_strip::inset_pill_tests`): layout at 1x,
  1.5x and 2x, overflow, drag lanes, close geometry, tooltips, contrast on
  every bundled theme, and the GNOME header bar. A seeded run of random tab
  events checks that the active tab stays on screen. Run a filter with
  `cargo test -p kettle-ui -p kettle-render <filter>`.
  `python3 scripts/test-native-titlebar.py` checks the native checker's
  fixtures; `just native-titlebar-smoke` checks a live macOS window.
- **macOS window sizing**: queued startup resizes, native-tab resizes and
  fullscreen exit are replayed portably. The default-window-size smoke must
  still report a 100x30 PTY with no corrective resize, and native tabs, DPI
  changes and fullscreen exit without a later resize need live checks.
- **Lane, toast and notice buttons**: 24-pixel targets, hover fills and
  tooltips that name the keys the lane handles.
- **Scrollback jump button** (`scrollback_receipt_hit`,
  `scrollback_pill_tests`, `scrollback_indicator_tests`): hit tests under
  receipts, notices and dialogs, colours on every bundled theme, and one
  "Viewing history" AccessKit node. Live check: Orca in a private GNOME
  session speaks "Viewing history" once per entry into history.
- **IME preedit**: `cargo test -p kettle-render -p kettle-ui ime_preedit_ -- --nocapture`.

Live check on GNOME and KDE Wayland: decoration negotiation, fractional
scale, window menus, drags and double-clicks, resize edges, tear-off and
redock, AT-SPI button activation and IME placement, then the X11 and
borderless fallbacks.

## Settings

Run `cargo test -p kettle-ui settings` and `cargo test -p kettle-render settings`.
They cover translated labels and notes, column measurement and clipping, hit
targets, short panels down to 200 pixels, sticky headings at both bundled font
sizes, and the accessibility projection. `scripts/test-capture-ui-states.py`
checks heading bands in `ctl` geometry. Settings text comes from `kettle-i18n`.

Live check with the exact candidate and target GPU:

- [ ] Inspect Appearance, Behavior, and Graphics in wide and narrow windows:
  the label/value gap, aligned values, active-category underline, long paths,
  wide characters, and long adapter names.
- [ ] Change blur, opacity and GPU settings. Contextual notes disappear when
  irrelevant, and pending changes keep neutral restart wording.
- [ ] Reduce the height and scroll. The focused row and its notes stay
  visible; footer clicks stay inert.
- [ ] Use keyboard, mouse, Tab/Shift+Tab, and Vim navigation in each language
  the change affects.

Refresh Linux Settings PNGs only from reviewed CI artifacts
([UI baselines](../TESTING.md#ui-baselines)).

## Appearance and colour

- **System appearance**: light and dark selection, portal and GNOME
  fallbacks for reduced motion, and the bundled light themes' contrast floors
  (`kettle-config` and `kettle-ui`). The Unix tests drive the GNOME read with
  `/bin/sh` stand-ins for `gsettings`. Live check: switch light and dark on
  macOS, Wayland and X11 with several windows and open overlays.
- **Blur and opacity**: blur counts as unavailable only on a settled answer,
  and Settings says so. At 60% opacity, check that GNOME (Wayland and X11),
  KDE on X11 and Windows without a system backdrop show the note. KDE on
  Wayland blurs without it.
- **Selection and cursor**: highlight ink and focused and inactive fills on
  every bundled theme and opacity. Run `cargo test -p kettle-render selection`
  and `cargo test -p kettle-ui selection`; pixel cases print `C09_GPU_SKIP`
  without an adapter. `kettle-core` tests both copy policies.
- **Dimming** (`regression_` in `kettle-render` and `kettle-ui`): inactive
  panes, decorations, emoji and lanes dim once and keep a contrast floor.
- **Fonts**: both platform defaults (13 px on macOS, 14 px elsewhere) are
  tested on every host.

## Profiles, palette and quick terminal

- **Profiles and layouts**: `cargo test -p kettle-ui app::profiles` and
  `cargo test -p kettle-ui profile_inventory_dispatch`. A blocked injected
  enumerator checks that menus, the palette and launches use the last
  completed profile list, and a private `XDG_CONFIG_HOME` saves and reloads a
  layout. Native submenus, real launches and Spanish layout need a live
  pass.
- **Quick terminal**: positions, slide motion, show/hide/autohide, config,
  CLI activation and key mapping run portably; `review_quick_` covers cold
  launch, reopen and placement. Run the `kettle-config`, `kettle-ctl`,
  `kettle-i18n`, `kettle-ui` and `kettle` suites. Live check: repeated toggles
  make one window, focus returns on hide, switching apps autohides, and all
  five positions work across mixed-DPI monitors, with and without Reduce
  Motion.

### Wayland GlobalShortcuts portal

`quick_terminal::portal` tests run the portal against zbus's in-process
transport, with no session bus or desktop: activation, release, refusal,
cancellation, stale signals and a shared registration lock across builds.

`scripts/check-quick-terminal-portal.py --execute --binary PATH` starts a
private bus and headless GNOME Shell. `--seed` preconfigures only private
dconf for the returning-shortcut path; omit it to exercise the private dialog.
Do not run it on your active desktop session. The script replaces the entire
environment, including HOME, XDG directories, XDG_RUNTIME_DIR, TMPDIR and
KETTLE_TEST_OS_CTL_DIR, routes both D-Bus addresses to its private daemon, and
excludes systemd service activation. `just quick-terminal-portal-self-test`
checks that isolation without starting anything and runs in the gauntlet.

Within that fixture, load probes with its private `environment.json` and verify:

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

`--verify-observations PATH` checks a JSON object with `before`, `summoned`,
`dismissed` and `withheld` focus states; the script's oracle self-test gives
the exact fields. It validates the recorded assertions, not a real
compositor. Keep raw captures private.

## Agent launchers and shell integration

- **Launchers**: the Claude launcher tests in `crates/kettle/src/agent_setup.rs`
  classify every option and refuse print mode, hooks-off modes, subcommands
  and unknown options; refusal notices never echo arguments, paths or
  environment values. The drift guard classifies every option in a captured
  `claude --help`. To diff that capture against the installed CLI:

  ```sh
  cargo test -p kettle claude_help_matches_installed_cli -- --ignored
  ```

  These tests do not prove that every Codex fallback reaches the notice
  ([Linux card launches](../AGENT.md#linux-card-launches)). Live check on
  Linux: the notice appears only in a Kettle pane with terminal stdin and
  stdout, and non-terminal launches stay silent.

- **Wrappers and markers**: `crates/kettle-ui/src/codex_shell.rs`
  byte-compares the wrapper and entry forms with `scripts/fixtures/agent-wrappers/`
  and the startup snippets with `scripts/fixtures/shell-integration/`, and runs
  the bash and sh forms with a stand-in Kettle. A real zsh forwarding run is a
  manual check. Native zsh and fish startup tests skip an unavailable shell.
- **Shells**: `just shell-integration-check` runs the shipped snippets in
  installed shells, including Fish from directories with spaces and quotes.
  CI runs Fish 3.7, 4.2 and 4.9. A real agent run with card delivery through a
  user wrapper is not part of CI; see
  [ccx entry script](acceptance.md#ccx-entry-script).
- **File cards and pickup**: `cargo test -p kettle-ui regression_` covers
  waiting file cards, pickup lifetimes and WSL path translation without a
  desktop. Native Linux pickup and Windows WSL mounts need their own checks.

## Other areas

- **Accessibility**: pane-lifetime tests close, reap and move panes without a
  window and check that announcement state survives. See
  [Accessibility checks](accessibility.md).
- **Lua sandbox**: `cargo test -p kettle-ui sandbox_pattern_` checks pattern
  work budgets; `lua_pattern::tests::differential_lua54_patterns` compares
  matching with native Lua. The isolated fixture requires the work-limit
  error from all five call forms in each sandbox mode, and its watchdog
  advances only on progress, so host scheduling does not count as pattern
  work.
- **Keyboard**: native Shift/`+`/`=` events for imported `Ctrl+Plus`. The
  control API's keybind dispatcher has no layout character, so it cannot stand
  in for this check.
- **Links and hints**: decoration in both `link-underline` modes, the
  destination pill, hint labels and their AccessKit nodes. `ui_geometry`
  reports `pane_statuses` and `hint_labels` without destination text.
