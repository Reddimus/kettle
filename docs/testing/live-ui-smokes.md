# Live UI smokes

Part of the [Testing overview](../TESTING.md). Smokes that drive real Kettle windows, how to run one, and how to read its result.

Use an isolated desktop and a disposable application instance.
The Python harness starts its own instance with a full control server.
It saves geometry, screen/cell data, logs, and screenshots as each case needs.
Default Unix artifacts go under `target/diagnostics`.
Some captures contain terminal text or local paths; inspect them before sharing.

Most recipes below build or select a release binary.
`--cargo-release` uses Cargo's reported executable, including a custom target
directory or configured target triple.
A direct `--kettle` invocation uses exactly the binary you supply.
Record its revision and build identity.

## Prepare the desktop

Linux needs an X11 or Wayland session and a working GPU backend.
Xvfb can cover windowed control paths with software rendering.
It cannot establish physical input, monitor behavior, or native Wayland behavior.
Tests that need focus may need a window manager as well.

macOS needs an unlocked Aqua console.
Native event injection, accessibility, and screen capture may require grants
for the process launching the test.
A locked or unavailable desktop fails the Python harness preflight.
It is not a successful skip.

Clipboard tests replace the desktop clipboard.
Linux bitmap paste needs `wl-copy` on Wayland or `xclip` on X11.
Video receipt tests need ffmpeg to generate their default fixtures and a usable
media worker for native posters.
Follow the existing worker installation/signing path in
[INSTALL.md](../INSTALL.md); a plain unsigned sibling is not macOS release proof.

## Smoke map

This is the single index of live smoke names and recipes.
"Linux/macOS" describes the maintained recipe path in this snapshot.
Some helper code retains Windows branches, but those are not supported native
release acceptance. A dash means no dedicated just recipe exists.
Prerequisites beyond the desktop are included in the proof column.

| Name | Just recipe | What it proves or captures | Platform |
| --- | --- | --- | --- |
| Live renderer | `just live-render-smoke` | Grid cursor blink changes only a cursor-sized region | Linux/macOS |
| Agent TUI | `just agent-tui-smoke` | Shell, installed clients, tmux, and clean/configured Neovim states; optional clients can skip | Linux/macOS |
| Agent CLI | `just agent-cli-smoke` | Mandatory PTY/JSON/MCP probes plus available client version/help checks; no composer attachment proof | Linux/macOS; required in macOS CI |
| Native titlebar | `just native-titlebar-smoke` | Both titlebar styles: traffic-light separation, single-tab centring, geometry, resize, native fullscreen and restoration | macOS |
| Modal shortcuts | `just modal-shortcuts-smoke` | Command chords do not act as ordinary modal letters | macOS |
| Interaction | `just interaction-smoke --isolated-clipboard` | Multiline input, wheel, selection/copy, tabs, context-menu split, and screenshots | Linux/macOS |
| Selection autoscroll | `just selection-autoscroll-smoke` | Held selection scrolls at both vertical pane edges; native pointer on macOS, control path on Linux | Linux/macOS |
| Image paste receipt | `just image-paste-receipt-smoke --isolated-clipboard` | Bitmap paste and expanded, compact, hover-expanded receipts; replaces clipboard | Linux/macOS |
| Video paste receipt | `just video-paste-receipt-smoke --isolated-clipboard` | Two pasted video files produce bounded poster receipts; needs ffmpeg and worker | Linux/macOS |
| Hover wheel | `just hover-wheel-smoke` | Wheel targets hovered pane; no swapchain screenshot support required | Linux/macOS |
| Window close isolation | `just window-close-isolation-smoke` | One detached child's exit leaves the sibling OS window and pane alive; Linux needs xdotool | Linux X11/macOS |
| Touchpad scroll | `just touchpad-scroll-smoke` | Fractional wheel deltas accumulate into scrolling through the real conversion path | Linux/macOS |
| Tabbar click | `just tabbar-click-smoke` | Multi-tab click state with PNG and tab geometry evidence | Linux/macOS |
| Pane drag | `just pane-drag-smoke` | Shared pane drag via ctl input; checks arming, slop, right-column drop and final geometry | Linux/macOS |
| Tear-off | `just tearoff-smoke` | Control-plane detach/broadcast, then real pointer tear/follow/redock/cancel on X11 | Linux/macOS control tier; X11 live tier |
| Tab title | `just tab-title-smoke` | Cwd-derived title recovers from shell truncation | Linux/macOS |
| Split titlebar | `just split-titlebar-smoke` | Cwd titles at both pane edges and focused/receiving/inactive colors | Linux/macOS |
| Text presentation | `just text-presentation-smoke` | Text-style bullet uses a monochrome face | Linux/macOS |
| Update toast | `just update-toast-smoke` | Presented-frame gating, seven-second expiry, terminal preservation, Details/About, dismissal and once-per-state restart receipts | Linux/macOS |
| Split exit resize | `just split-exit-resize-smoke` | Exiting split restores survivor grid and tty winsize | Linux/macOS |
| Steady uploads | `just steady-uploads-smoke` | Explicit wgpu frames and cursor blink avoid GPU uploads; paced output uses mapped writes where available. On Linux a separate CPU window stays idle | Linux/macOS |
| Cursor blink layer | `just cursor-blink-layer-smoke` | Native layer handoff, idle behavior, and exits; `--pixels` needs Screen Recording | macOS |
| Job control | `just job-control-smoke` | Shell editing across suspend/bg/fg/exit, alternate screen, and negative controls | Linux/macOS |
| Zoom keybind | `just zoom-keybind-smoke` | App zoom chords resolve and change geometry | Linux/macOS |
| Alt-arrow zoom | `just alt-arrow-zoom-smoke` | Focus actions fall through at edges or hidden neighbors and dispatch for visible neighbors | Linux/macOS |
| Zoomed layout keys | `just zoomed-layout-keys-smoke` | Pane-focus chords reach a Kitty-owning client when zoom hides destinations; unzoom remains owned | Linux/macOS |
| Pane focus reports | `just pane-focus-reports-smoke` | DEC 1004 reports follow keyboard focus once per change | Linux/macOS |
| Color scheme | `just color-scheme-smoke` | DEC 2031 subscriber receives light/dark changes | Linux/macOS |
| Theme picker | `just theme-picker-smoke` | Preview, Esc restore, Enter persistence, Settings and menu entry points | Linux/macOS |
| Remote links | `just remote-links-smoke` | Shift-picked missing path bypasses confirmation; tmux leg skips if unavailable | Linux/macOS |
| Raw paste | `just raw-paste-smoke` | Multiline paste into an unbracketed shell proceeds; macOS restores its clipboard, other hosts need isolation | Linux/macOS |
| Program keys | `just program-keys-smoke` | Client-owned Shift+Left reaches Kitty client, then returns to split resize | Linux/macOS |
| Search selection | `just search-selection-smoke --isolated-clipboard` | Open search bar preserves grid selection, copy, menus, focus, shortcuts, and Esc | Linux/macOS |
| Bell flash | `just bell-flash-smoke` | Only ringing pane brightens, then pixels return to baseline. Needs motion allowed: `reduce-motion = off`, or the system's Reduce Motion off under `auto` | Linux/macOS |
| Default window size | `just default-window-size-smoke` | Monitor-fitted defaults and explicit sizing; needs a sufficiently wide monitor | Linux/macOS |
| Line edit chords | `just line-edit-chords-smoke` | Text-action backspace, macOS default chord, and search word deletion | Linux/macOS |
| Dock menu | `just dock-menu-smoke` | Real Dock rows, window list, minimized New Tab restoration and New Window effect; accessibility, plus an isolated bundle or no other Kettle instance | macOS |
| Window app ID | `just window-app-id-smoke` | New windows retain a renamed build's X11 class after its executable is replaced; runs under private Xvfb | Linux; required in Linux CI |
| Live stress | `just stress-live [S1 … S10]` | Floods, resize storms, 101 tabs and 151 panes, huge pastes and titles, config churn, hostile media and 64 control clients leave Kettle alive and answering; S6 replaces the clipboard, then restores it; S9 needs a working worker | Linux/macOS |
| Underline scroll | `just underline-scroll-smoke` | Repeated git-diff/delta scrolling preserves underline pixels; needs git, delta, less | Linux/macOS |
| Search history | - | Scrollback search status, cells, and highlight pixels; direct helper case | Linux/macOS; required in Linux CI |
| Native image paste routes | - | Native paste shortcuts, PRIMARY/middle-click, managed image path, and optional real composer attachments | Linux/macOS |
| Launch-scoped cards | - | Simulated agent TTY launches, receipt privacy, card pixels, exit, and shelf fallback | Linux |
| Centered media viewer | - | Worker-backed viewer routing and live pixels through native X11 input | Linux X11 |
| Centered confirmations | `just confirmation-smoke` | Two-pane close, safe Cancel, pointer/Space release, scrolling, retained Settings, visible text, and input isolation | Linux X11 |

To run the Dock smoke alongside an installed Kettle session, pass an isolated
candidate bundle's executable explicitly:

```sh
launchctl asuser $(id -u) python3 scripts/check-live-ui-smoke.py \
  --kettle /path/to/candidate/kettle.app/Contents/MacOS/kettle dock-menu
```

The harness requires exactly one running process from that bundle and exactly
one running Dock tile with its canonical bundle URL. It uses retained native
Accessibility handles for that tile and its menu items; ambiguous identity fails
before interaction. An unbundled executable still requires no other Kettle
instance. This checks the menu's behavior, not the icon's composited pixels.


The portable `kettle-ui` regressions below exercise queued facts expiry behind a
blocked check, card placement after a pane narrows during the wait, pickup
issuance after a wait longer than its lifetime, and failed WSL translation at
delivery. Each failed before its corresponding fix. Run them without a desktop:

```sh
cargo test -j 2 --locked --offline -p kettle-ui regression_waiting_file_facts_expire_while_another_check_is_stalled
cargo test -j 2 --locked --offline -p kettle-ui regression_waiting_file_card_uses_current_pane_geometry
cargo test -j 2 --locked --offline -p kettle-ui regression_file_pickup_lifetime_starts_at_publication
cargo test -j 2 --locked --offline -p kettle-ui regression_failed_wsl_translation_does_not_deliver_a_space
```

These fixtures do not replace native Linux pickup or Windows WSL mount checks.

S9 checks held pixels for good media, refusals for broken inputs, and metadata-only
cards for unsupported or oversized files. The worker and its parent directory
must not allow group or other writes; stage a private executable copy if the
build used a shared-write umask. On macOS the worker also needs the expected
Developer ID signature. Record an unavailable worker as an unrun gate.

Confirmation acceptance checks the centered panel and button bounds, initial
Cancel focus, Enter-repeat isolation, Space activation on release, explicit
confirmation, and blocked outside clicks. Pressing a button and releasing
outside it or over a different button must leave the question open. Exercise
a two-pane close request, scrolling in a short window, and an actual keybinding
conflict opened over Settings. Cancellation must preserve both panes and the
configuration. Geometry tests cover narrow windows, translated labels, and
scaled text. Native screenshots must show heading and button text; GPU checks
verify retained Settings beneath the dimming. The accessibility projection must
contain only the modal controls and restore Settings after cancellation.
The visibility checker must reject a filled button without label pixels. A
native Kitty recorder verifies a held Space release, and SGR mouse reports
verify that opening the dialog ends each of five held buttons exactly once.

## Run a helper directly

For cases without a just recipe, use an existing release binary:

```sh
python3 scripts/check-live-ui-smoke.py --kettle ./target/release/kettle search-history
python3 scripts/check-image-paste-parity.py --kettle ./target/release/kettle
```

On Linux, isolate native paste routes from your normal clipboard with Xvfb:

```sh
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-image-paste-parity.py --kettle ./target/release/kettle
```

That helper needs xclip, X11 utilities, and libXtst on Linux.
Its optional `--codex` argument selects an installed client.
CI supplies a checksum-pinned Codex 0.172.0 binary and an offline provider.
The test waits for the actual composer, adds attachments, and submits no prompt.
The mandatory recorder client proves terminal routing separately.
A version/help probe does not prove that a real composer accepts an attachment.

Linux card and viewer checks use independently built workers.
Run both helpers inside an isolated X11 server to protect your desktop and clipboard:

```sh
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-agent-cards-smoke.py --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker --out target/diagnostics/agent-cards
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-media-viewer-smoke.py --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker --out target/diagnostics/media-viewer
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-confirmation-smoke.py --kettle ./target/release/kettle --out target/diagnostics/confirmations
```

The card fixture needs Rust, Python, and Node already installed.
It also needs FFmpeg to make its JPEG, WebP, animated GIF, and MP4 fixtures,
and xclip for its private clipboard.
It uses simulated Codex 0.163 and Claude Code 2.1.303 harnesses and makes no
model calls. Both native profiles must render and open PNG, JPEG, WebP, GIF, SVG,
Mermaid, Markdown gallery, PDF, video, and generic-file cards. The npm profile
and unscoped shelf fallback use SVG. Separate SVG cases retain Codex 0.162.0
and Claude Code 2.1.280 coverage, and simulate later minor versions to check
minimum-version admission. Every launch must clean up its cards on exit.
The native Codex fixture also checks preview context menus, keyboard dismissal,
image/frame/page and source copying, playback, pinned previews, and menus in narrow previews.
The viewer helper checks distinct PDF pages, Home/End and first/last page
boundaries, and Markdown gallery paging in addition to focus, pan, and pin.
Control-API clicks must open the centered preview's menu and dismiss the viewer
without changing the terminal.
Xvfb fixture success does not establish official-client or GNOME Wayland
acceptance. The viewer helper uses native X11 input.

The Claude launcher unit tests in `crates/kettle/src/agent_setup.rs` cover
switches, one-value, optional-value, and multi-value options, including aliases
and inline values. They check that option values stay values, that optional
and multi-value options stop before an argument starting with `-`, and that a
prompt after multi-value options needs `--`. Refused groups cover print mode
and its options, detached sessions, hooks-off modes, help and version output,
subcommands, unknown options, missing values, extra prompts, and non-Unicode
arguments. Refusal notice tests cover unknown options, hooks-off modes and
strict MCP configuration. `NoCard` unit tests check fixed notices for both
agent names across unreadable and unsupported versions, executable checks,
server failures and declined registration. They pin deliberately silent
refusals and check that argument values, prompts, paths, versions, pids,
environment values, control characters, and unsafe or overlong option names
never leak into the notice. These formatting tests do not prove that every
Codex fallback reaches the notice path; see
[Linux card launches](../AGENT.md#linux-card-launches).

Status unit tests cover the fixed Kettle, own-command and unchecked launch
lines without echoing environment values. Print-form tests cover function,
wrapper and entry selection for both agents, including entry scripts without
a shell selection. Marker-reader tests accept only known agent names and
exact `0:<shell_pid>` or `1:<shell_pid>` values; bare `0`/`1`, different PIDs,
leading zeros, signs, extra characters, empty, missing and non-Unicode values
are unchecked. Unknown names do not read the environment.

`crates/kettle-ui/src/codex_shell.rs` byte-compares all wrapper and entry
forms against `scripts/fixtures/agent-wrappers/`, and both agents' startup
snippets against `scripts/fixtures/shell-integration/`. Real bash wrapper
and sh entry runs use a stand-in Kettle to check verbatim arguments (empty,
spaces, newlines and literal `--`), the account environment prefix on both
branches, exit-status propagation, and fallback outside a pane or when Kettle
is missing or not executable. Saved entry scripts named `claude` or `codex`
exit 2 with the refusal message on stderr; `claude-entry` and `codex-entry`
retain normal launch and fallback behavior. Bash, sh, zsh and fish syntax
checks include Kettle paths with quotes and newlines. The forwarding test
executes bash and sh, not zsh; a real zsh wrapper forwarding run is a separate
manual check.

Native zsh and fish startup tests cover both agents with no user function,
a user function, aliases in zsh, abbreviations in fish, autoloadable functions,
and stale inherited markers in both directions. They check that fish
abbreviations leave Kettle's function defined, zsh aliases leave an empty
marker, and checked markers contain the defining shell's own PID and remain
exported to sh children. They also check that zsh's one-shot hook removes
itself. Native tests skip an unavailable shell, and zsh can skip when the
system zshenv prevents injection. The portable
`pane_spawn_strips_inherited_agent_function_markers` test in `mux.rs` checks
that both markers enter the spawn's removal list before the terminal starts.

`scripts/check-shell-integration.py` also asserts Codex markers for Kettle's
function and an autoloadable user function, including the defining shell's
own PID, stale inherited values, and export to sh children. It also checks
that a zsh alias leaves an empty marker and a fish abbreviation does not
suppress Kettle's function. Rust reader tests cover PID mismatches in child
shells. The shell path tests verify that piped Codex fixtures cannot inherit
the runner's controlling terminal. Fish checks run only when fish is installed.
The CI fish job exercises Fish 3.7, 4.2 and 4.9, and the Linux build job also
installs fish. A real ccx run and real card delivery end to end through a user
wrapper are not part of CI. The [manual ccx acceptance](acceptance.md#ccx-entry-script-acceptance)
records the verified entry recipe and tested versions; that scoped result does
not make CI exercise the live integration.

The drift guard classifies every option and subcommand in the captured Claude
Code 2.1.317 `claude --help`, and reads each option's arity from its
declaration (`<value>`, `[value]`, `<values...>` or none), so each option needs
a matching arity or an explicit exclusion. To diff the capture against the
installed CLI, opt in with:

```sh
cargo test -p kettle claude_help_matches_installed_cli -- --ignored
```

This check needs an installed Claude Code CLI. It checks help drift, not
rendered-card acceptance. Native Linux verification must also check that the
fallback notice appears only in an eligible Kettle pane with terminal stdin
and stdout; non-terminal launches must stay silent.

## Read the result

The helper's `all` case does not include every scenario.
Dock, clipboard receipt, selection-autoscroll, hover-wheel, and window-isolation
cases have explicit opt-ins. Use the table instead of treating `all` as a gate.

Clipboard-replacing cases require `--isolated-clipboard`: `interaction`,
`search-selection`, image/video paste receipts, `all`, and `raw-paste` outside
macOS. Use it only on a disposable desktop, such as a separate Xvfb server;
it does not create isolation. For example, with a built binary:

```sh
xvfb-run -a python3 scripts/check-live-ui-smoke.py --kettle target/release/kettle --isolated-clipboard raw-paste
```

The corresponding `just` recipes forward this option. macOS `raw-paste` instead
uses the modal probe's bounded snapshot of every clipboard item and format.
An uncapturable clipboard refuses the check before writing. Restoration only
replaces the probe's own text and generation, preserving a later foreign copy.
Startup failures do not read or replace the clipboard. Clipboard providers are
terminated and reaped if writing the fixture fails. Raw paste requires standalone
command output, so it works with shell echo disabled and cannot pass on
command echo alone.
Video receipt checks require both copied filenames, including names split
across physical terminal rows.
Shared fixture configs disable automatic copy-on-selection, so selection-only
checks do not replace the clipboard when releasing a drag.

`just stress-live` runs every scenario when given no names. Each one must
leave Kettle alive with no panic in its log, answering `get_state` within 2 s
and echoing a typed command within 1 s. The script's docstring lists the
scenarios; `--self-test`, part of `just script-fixture-self-test`, checks the
pass criteria without a desktop.
The tab scenario must reach 101 tabs and 151 panes and close back to one of
each. Run it with enough process file handles, for example `ulimit -n 2048`
in the test's launch shell. A reduced workload fails the gate.
The control storm allows connection-cap closures. On macOS, closing an accepted
socket can make `LOCAL_PEERPID` return `ENOTCONN` before a request is sent; only
the native error 57 is accepted there. Other transport failures still fail.

The tear-off recipe has two tiers. Its shell helper skips native pointer work
outside X11. The control tier alone cannot prove the native drag gesture.
The pane-drag recipe uses the shared control/native gesture handlers. It selects
the right column by position, since split rounding can make the left column
wider, and verifies the final right-edge geometry as well as pane order.
This control-plane check does not prove native pointer event delivery.

The steady-upload case requires a live wgpu renderer before reading upload
counters. It needs a focused window for blink and output phases. A separate
Linux CPU fixture checks that an unchanged window stops presenting.
`--screenshots-only` runs the narrower screenshot phase for environments such
as Xvfb without a window manager. Record that restriction.
A screenshot-capability failure is distinct from a rendering failure.

Inline-card GPU tests print `INLINE_CARD_GPU_ACCEPTANCE` for actual acceptance
and `INLINE_CARD_GPU_SKIPPED` when the adapter cannot exercise it.
Require acceptance for both Grid and Legacy cases you claim to have tested.
Headless readbacks still do not prove native input or installed-package behavior.

The `c09_` selection tests sweep every bundled theme, ANSI ink and sampled
program background at opaque and translucent alpha values. They require 7:1
text and 1.3:1 focus separation, and pin the original explicit-user colours.
The outline check compares exposed union edges at 1x and 2x without fonts or
per-cell seams. Hint checks cover the held drag, eight-second release tail,
once-per-process suppression, cancellation, localized physical modifiers and
the single polite Status whose full text matches the painted projection.
Native Linux, macOS and Windows input and assistive-technology runs remain
necessary to validate actual event delivery and announcements.

The `regression_` tests in `kettle-render` and `kettle-ui` cover close-chip
contrast with an overridden chrome background, pane and lane dimming order,
single dimming of terminal decorations, inactive color emoji dimming with an
ordinary-text contrast floor in Grid and Legacy, picker pointer routing, translated
theme queries and scroll-arrow containment in subpixel strips. The headless
pixel cases print a skip when no GPU adapter is available; portable colour,
geometry, draw-order and picker interaction tests still run. Report those
skips separately from pixel acceptance. Picker interaction tests exercise
all four modal projections without a native window.
The emoji pixel cases also skip explicitly when no color emoji font is available.

Font defaults are exercised for both platform choices on every host: 13 px
on macOS and 14 px elsewhere. Startup tests load the bundled font to check
fresh and maximized grids, including 1280-logical-pixel displays and the
1440x900 non-macOS default-window smoke guard. The card-hover outline,
inactive emoji/text and tab-control pixel tests run explicitly at both 13 px
and 14 px even on macOS. `inactive_bundled_text_retains_contrast_after_raster_coverage`
checks the real bundled mask at four subpixel phases without a GPU, on black
and white backgrounds in both blend modes. The painted stems must retain
4.5:1 contrast after coverage and output rounding. A separate headless test
draws dark text after four spaces on white in Grid and Legacy at both sizes,
including Legacy's half-pixel placement at 14 px. The portable check does not
replace these readbacks.

Portable renderer checks cover color-glyph dimming material, shader inputs and
cache invalidation on focus or dimming changes. Animation stills tests use
distinct APNG frame colors and fractional delays to verify that selection keeps
frame starts unrounded while returned timestamps use milliseconds.

## Authenticated agent and configured editor checks

The default agent TUI smoke uses version/help probes for installed agents.
For real marker prompts and the Claude diff-panel probe, explicitly opt in:

```sh
KETTLE_AGENT_AUTH_SMOKE=1 just agent-tui-smoke
```

This path uses installed client credentials and makes real model calls.
Confirm access before running it; its result is separate from offline coverage.
Inspect each probe in `result.json`, even when the helper exits successfully:
optional client failures do not fail the whole run. An `auth_failed` probe can
also mean exhausted service quota or another client error. Read the captured
client output to determine the cause before changing authentication.
For configured Neovim/AstroNvim, the direct helper accepts `--astro-config` and
`--nvim-data`. Supply your installed configuration/runtime directories.
The helper copies them into an isolated sandbox before use.
Keep the provenance record and distinguish clean from configured editor results.
