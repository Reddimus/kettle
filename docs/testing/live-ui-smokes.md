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

S9 checks held pixels for good media, refusals for broken inputs, and metadata-only
cards for unsupported or oversized files. The worker and its parent directory
must not allow group or other writes; stage a private executable copy if the
build used a shared-write umask. On macOS the worker also needs the expected
Developer ID signature. Record an unavailable worker as an unrun gate.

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
Its optional `--codex` argument selects an installed client: the test waits
for the actual composer, adds attachments, and submits no prompt. CI supplies
a checksum-pinned Codex binary and an offline provider. The mandatory
recorder client proves terminal routing separately.
A version/help probe does not prove that a real composer accepts an attachment.

Linux card and viewer checks use independently built workers.
Run both helpers inside an isolated X11 server to protect your desktop and clipboard:

```sh
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-agent-cards-smoke.py --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker --out target/diagnostics/agent-cards
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-media-viewer-smoke.py --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker --out target/diagnostics/media-viewer
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-confirmation-smoke.py --kettle ./target/release/kettle --out target/diagnostics/confirmations
```

The card fixture needs Rust, Python, and Node already installed.
It also needs FFmpeg to make its image and video fixtures, and xclip for its
private clipboard. It uses simulated Codex and Claude Code harnesses, at the
minimum and current supported versions, and makes no model calls. Each native
profile must render and open every card type, and every launch must clean up
its cards on exit. The viewer helper checks paging, focus, pan and pin, and
that control-API clicks open the centered preview's menu and dismiss the
viewer without changing the terminal.
Xvfb fixture success does not establish official-client or GNOME Wayland
acceptance. The viewer helper uses native X11 input.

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

The corresponding `just` recipes forward this option. On macOS, `raw-paste`
instead snapshots every clipboard item and format and restores them, and
refuses to run when the clipboard cannot be captured.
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
