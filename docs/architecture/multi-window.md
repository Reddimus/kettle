# Multi-window app and window chrome

Part of the [Architecture overview](../ARCHITECTURE.md). The in-process
multi-window app, startup and activation, window chrome on macOS and Linux,
the quick terminal and process exits.

## In-process multi-window

Every Kettle window lives in one process. `App` holds
`windows: BTreeMap<u64, WindowState>` (`crates/kettle-ui/src/window_state.rs`).
Each `WindowState` holds its winit window, renderer, `Mux` tab and split tree,
and input and overlay state; `App` keeps the process globals (config,
event-loop proxy, ctl server, Lua VM).

- **Take-out/put-back dispatch.** Each `ApplicationHandler` entry point
  removes the addressed window from the map, runs the inner handlers with
  disjoint `&mut App` and `&mut WindowState` borrows, then puts it back.
  Window closes go through one funnel (`pending_window_closes` →
  `finish_window_dispatch`). A close request can be consumed only by the
  window that produced it, even while ctl dispatch has a sibling checked out,
  and the event loop exits only when no windows remain.
- **Pane ids are process-global** (`NEXT_PANE_ID`), so the control plane and
  the session file address panes unambiguously across windows.
- **PTY wakes fan out** to every window, gated per window by each pane's
  output-generation counter. Plain output emits no `TermEvent`, so that
  counter is the only reliable "this pane has new bytes" signal. The reader
  publishes it with release ordering before requesting its pane's wake, and
  parser callbacks never bypass that path.
- **Filesystem notifications are hints, not commands.** The config and
  remote-command watchers observe the containing directory, so atomic
  replacement works everywhere, and react only to a create, modify or remove
  of the exact path. Access events are ignored, because on Linux reading the
  watched file emits `Access(Open)` and would loop. Each watcher has a
  one-in-flight latch that re-arms just before the read, so a racing edit is
  not lost. A config change settles briefly through `WaitUntil` (the event
  thread never sleeps), then loads once and applies to every window. Profile
  switching reads a bounded config snapshot before changing the active path,
  and the reload uses that same snapshot, so deleting the file after the read
  cannot reset Kettle to defaults.
- **The remote spool is at-most-once.** `--remote-send` appends one
  `send-text-json <JSON_STRING>` line per argument, so payload lines can never
  become operations; the receiver still accepts the older `send-text` form.
  Sender append and receiver claim share an advisory lock. A claim reads and
  truncates one bounded batch, then dispatches it from an in-memory FIFO, so a
  crash after the claim loses the rest of that batch. Processes watching the
  same spool compete for batches, so give each receiver its own
  `--remote-file`. `kettle ctl` is the acknowledged alternative.
- **Runtime diagnostics record phases only.** A watchdog watches fixed
  event-loop phase names and writes one private, rotated record after a
  bounded stall or a backend error. Records hold only version, pid, display
  backend, phase, timing, window count and a sanitized error; terminal bytes,
  commands, environment values and paths never cross that boundary.

### Window accents

With `accent-color = auto` (the default) each new window takes a theme-pool
hue that no live window holds, while one is free. A theme switch maps every
window's pool slot onto the new pool, so windows shift together. Each
`WindowAccent` owns a live colour handle and `App` keeps weak references, so a
closed window releases its hue; a torn-off window avoids its opener's colour
and claims its own before its first paint. Cross-process dedupe is best
effort, through a presence registry in `kettle-ctl`
(`crates/kettle-ctl/src/presence.rs`): one private, size-capped JSON file per
window, validated before it takes part, and written by one bounded writer
off the UI thread. `accent-color = theme|off|none` opts out, and a hex value
pins one colour.

## Startup

Both window constructors measure the font before creating the window
(`StartupFonts` in `kettle-render`) and size it through one rule
(`startup_surface` in `app/startup.rs`). An explicit
`window-width`/`window-height` opens at exactly that grid. Otherwise the
default grid is sized in logical pixels, so HiDPI gets the same grid, and
fitted to the primary monitor (the largest one on Wayland)
(`default_startup_inner_size`). Restored and explicit geometry are applied
afterwards and win.

Wayland constructors request the first redraw instead of presenting inline:
winit paints its decoration subsurfaces before `RedrawRequested`, and
committing the main buffer earlier lets the compositor clip the decorations
out of the grid.

Startup overlaps slow work with the event loop's own start:

- **Fonts.** `run_with` starts the `kettle-font-preload` thread
  (`font_preload.rs`) before building the event loop. It enumerates system
  fonts, loads the bundled face and warms the configured family. On macOS it
  raises itself to the user-initiated QoS class, because a thread spawned from
  the main thread starts lower and joining it does not raise it. The first
  window joins the thread; if it could not start, the window loads fonts
  itself, as later windows do.
- **Vulkan.** Where Vulkan is the first GPU attempt (Linux and FreeBSD with
  the default backend order or `gpu-backend = vulkan`, no GPU pin, auto power
  preference), `EarlyGpuInstance` creates window 1's instance on the
  `kettle-gpu-init` thread. Only that first attempt uses it, and an instance
  nobody took is destroyed by its own thread.
- **macOS first pane.** An eligible first pane spawns after `App` is built and
  before `run_app`, while AppKit finishes launching. The pure `startup_plan`
  decides eligibility; a command or directory override suppresses restore,
  and session restore, layouts and tab handoffs keep the resumed path. Output
  before `run_app` parses into the grid, and the wake queues in winit's proxy
  until `Resumed`. Linux always uses the resumed path.

`startup_trace` stamps each startup phase once with the raw monotonic clock
and prints them in order at the first presented frame under the
`kettle::startup` log target (`RUST_LOG=warn,kettle::startup=info`), which CI
reads. A separate opt-in `kettle::pty_geometry=info` diagnostic records the
first Unix PTY's geometry and resize attempts as one `native_pty_v1` JSON
line, with no command, directory, environment, title or terminal data; it
stays off in ordinary launches.

## Activation

```mermaid
sequenceDiagram
    accTitle: A plain launch joins the running Kettle
    accDescr: A no-argument launch asks this build's primary to open a window and exits once it is open, becomes the primary if none answers, and runs on its own if the primary cannot take it.
    participant L as New launch
    participant A as Primary's activation worker
    participant U as Primary's UI thread
    L->>A: open_window, with an idempotency key
    alt the primary takes it
        A->>U: hand off the request
        U-->>A: the OS window is open
        A-->>L: activated
        Note over L: exits
    else no primary answers
        Note over L: takes this build's lock and becomes the primary
    else busy, incompatible, or timed out
        Note over L: runs as a separate process
    end
```

A no-argument GUI launch first uses the private activation endpoint under the
per-user runtime directory, where one advisory lock elects a primary. The
endpoint accepts versioned `open_window`, `focus_or_open` and
`toggle_quick_terminal` requests of bounded size. The primary verifies that
peers are the same user, and the connecting launch authenticates the primary
before sending its identity. Each client gets its own bounded worker with a
deadline on every read and write, so one stuck connection cannot serialize
later launches. The launch exits only after the UI thread confirms the OS
window is open. Because the window opens before the reply is written, delivery
is at-least-once, so every request carries a per-launch idempotency key: the
primary remembers what it did for each key and answers a retry from that
record, so a lost reply never opens a second window. A busy, incompatible,
timed-out or failed request falls back to a separate process, so a click is
never discarded. Any user-supplied argument bypasses activation, and
`--new-process` forces a separate process.

Each build, named by its source hash, elects its own primary under its own
lock and endpoint, so after an update the new build's first launch becomes
its primary while the old one keeps its windows. A new primary removes the
activation files of builds whose lock is free, and leaves shared per-user
state (the restorable session, pending remote commands, older agent files)
to another build's primary that is still alive.

On macOS the Dock's reopen event reads the bundle's current version off the
UI thread, so a newer bundle on disk starts a new instance instead of reusing
the running one. Its internal `--reopen` request follows the same election and
idempotency rules but focuses an existing window before opening one.

## macOS title bar

`macos-titlebar-style = tabs` creates decorated windows with a transparent
titlebar, a hidden native title and a full-size content view, so AppKit keeps
the traffic lights, shadow and rounded mask while Kettle's tab strip paints
the titlebar pixels. `app::titlebar` asks AppKit for the titlebar height and
traffic-light frames, with fallbacks. `native` style, non-top tabs and disabled
tabs keep AppKit's caption above the content view.

- `app::chrome::titlebar_tab_layout` centres the tabs on the window midline
  between symmetric reserves with a drag lane on each side
  (`TITLEBAR_DRAG_LANE_SIDE`). When the window narrows, the drag lanes shrink
  before any tab does, and below `tab-min-width` the tabs scroll between `‹`
  and `›`.
- The window's `TitlebarStrip` keeps the first shown tab. Scrolling never
  changes the selection, and a change of active tab, tab count or width
  scrolls just far enough to show the active tab. After a close with the
  pointer, `HeldTabs` keeps the strip's width and first tab while the pointer
  stays in the band, so the next close button lands under the pointer.
- One tab always stays visible and stands for the title. Its body is not a
  titlebar control, so AppKit drags the window from it, and a double-click
  there or on empty strip space runs `AppleActionOnDoubleClick`. A window move
  forgets a pending titlebar press, so a press after a drag is never read as a
  double-click.
- `+` and a dropdown share the strip's trailing edge; the dropdown holds
  Settings, the command palette, Shortcuts, Help and About. The AccessKit tab
  list holds only tabs; the strip's buttons sit beside it in a `Toolbar` in
  screen order (`tab_strip_roots`). The dropdown uses the ComboBox role, shown
  as AXPopUpButton, because the macOS adapter drops the expanded state.

The tab band's physical rectangles flow through `TabBar` to painting, clicks,
AccessKit, `ui_geometry`, IME placement, docking and tear-off. Content and
status bands reserve its height once, and the traffic-light inset narrows
tabs and dock targets without shifting terminal columns. Tab text, tooltips
and shortcut hints use chrome font metrics, independent of terminal font size
and `cell-width`.

AppKit observers keep each window's last logical client rectangle across
full screen and restore it, through the restored style, after the native
delegate finishes. Observers are removed before their window drops.

### macOS menu bar

The menu bar is Kettle's own (`macos_menu`). A pure, portable model defines
the translated Kettle, Shell, Edit, View, Window and Help menus with their
actions, enabled and checked state and live shortcut hints. Installation
replaces winit's startup menu on `resumed` and is reconciled after
focused-window dispatch and config reload; menu text follows the configured
language on reload.

- Help is registered with `setHelpMenu`, so macOS adds its search field.
- Full screen, Minimize, Zoom and Bring All to Front carry AppKit's own
  selectors, so the system adds no duplicates, but a Kettle target answers
  `toggleFullScreen:`, `performMiniaturize:` and `performZoom:` and routes
  them through winit, because AppKit's versions do nothing on a borderless
  window.
- AppKit's automatic window tabbing is turned off before the event loop
  starts (`disable_automatic_window_tabbing`); otherwise AppKit could merge
  Kettle windows into native tabs.
- The root NSMenu performs only native application key equivalents unless the
  keymap owns them. Kettle's own equivalents are declined, so the key event
  reaches winit with its physical key, layout, repeat and release intact.
  Mouse choices send existing actions to the focused window through the
  event-loop proxy.

## Linux Wayland header bar

`linux-titlebar-style = tabs` draws a libadwaita-style header bar when Wayland
uses client decorations. Stock winit cannot report whether the compositor
granted server-side decorations, so Kettle decides by desktop: when
`XDG_CURRENT_DESKTOP` names GNOME or another Mutter desktop (which offers no
server frame), the window is created undecorated and Kettle draws the header.
Elsewhere winit negotiates the compositor's frame, and X11 keeps the window
manager's.

- With one tab, no title edit and `tab-bar` not `always`, `lone_header_title`
  keeps one header row with `+`, Find, `≡` and the window controls around the
  window title. With more tabs, `linux_two_row_tabs` adds a second row
  (`LINUX_TAB_ROW_HEIGHT`) whose tabs span the full width, so an even number
  of tabs lines up with equal pane splits. `linux_title_space` limits header
  drag, double-click and menu handling to the first row.
- The title is drawn in bundled Fira Sans Bold, registered under its own
  family name so no installed font can match it; only Linux builds embed it.
  `+`, Find and the main menu are GNOME's symbolic icons rasterized as
  coverage masks (`header_icons`).
- Window controls follow libadwaita's sizes and the GNOME button layout from
  the shared `portal_settings.rs` watcher; a missing or invalid layout falls
  back to minimize, maximize, close on the right.
- A primary press on empty header space calls `drag_window`, a second nearby
  press toggles maximize, a secondary press calls `show_window_menu`, and a
  middle press is consumed. The inner resize band takes priority over header
  input except when maximized, full screen or not resizable; tiled windows keep
  it because tiled state is not available.

`TabBar::header_height`, `TabBar::header_title_rect` and
`TabBar::window_controls` carry physical rectangles to painting, pointer
routing, AccessKit and `ctl ui_geometry`. Terminal layout, title editing and
IME use the content area below. Startup adds the header before creating the
renderer, so an explicit grid size still holds.

## Chrome colours, buttons and overlays

Tab and status chrome derive from the theme. Chrome text has three roles in
`chrome::Colors` with contrast floors: primary at least 4.5:1; secondary
dimmed toward the background only down to 7:1 and never below 4.5:1 or past
the theme's own foreground; muted lifted back to 4.5:1. An unfocused window
dims its tab text and controls to a 3:1 floor and turns the active accent into
a neutral line. Glyph sizes are capped by `tab_strip::control_glyph_metrics`
so a scaled glyph stays centred and unclipped; click targets do not change.

Chrome buttons activate on release over the control that was pressed:
window controls, `+`, Find (`press_strip_button` / `release_strip_button`) and
tab close (`press_tab_close` / `release_tab_close`, which also arms on a
middle press anywhere on the tab). A press on `✕` therefore never starts a tab
drag, and a double press on a tab body (`double_click_tab`) edits its title.
Moving off the target, a layout change, focus loss or leaving the window
cancels the press. A modal that takes the pointer ends every held press
(`WindowState::cancel_button_presses`) and swallows the next primary press, so
a press whose release never came cannot take a later click's release. Menu
buttons (`▾`, GNOME's `≡`) open on press, as GTK's and AppKit's do. AccessKit
and ctl expose the same actions; synthetic input never impersonates a
compositor drag serial.

Link hover and quick-select hints are passive overlays projected from the
focused pane (`kettle-render::PaneStatus`): they reserve no cells and never
move pointer mapping or IME placement. `link_status_layout` places the link
status away from the hovered link and the row with the text cursor
(`Terminal::visible_cursor_row`), trying the top edge before covering that
row, and painting, AccessKit and `ui_geometry` share that placement. Typing,
the wheel, pointer exit and focus changes dismiss a hover; modifier presses
keep it, so the advertised opening gesture stays visible. The hand cursor
needs `link_click_opens`, the same test the press makes. OSC 8 captions show
the URI, not the displayed text.

## Window material and icon

Config reload syncs the native window style before laying out content.
macOS applies blur without frame subviews, and Reduce Transparency makes the
window opaque. Windows applies its system backdrop through DWM. Linux probes
the live Wayland registry before enabling winit's KWin blur; without that
protocol the configured opacity stays without blur. The live window and an
offscreen capture draw the same scene over a transparent clear, so no
live-only layer changes the configured alpha, and Settings marks blur
unavailable once the probe has answered.

The generated application icon is the font-independent `>_` mark, with
light and dark variants. Icon Composer owns the macOS adaptive mask and
lighting; Xcode's asset compiler emits `Assets.car`, `CFBundleIconName` and a
fallback `.icns`, so Finder, the Dock and the app switcher resolve the same
asset. macOS never decodes the icon at run time: an AppKit window has no icon
of its own, and winit's macOS backend drops whatever it is given. Linux and
Windows ship pre-rounded assets. The native result is checked by the
[appearance gate](../APPEARANCE-GATE.md), not inferred from the SVG source.

## Quick terminal

`kettle-ui::quick_terminal` owns a pure visibility and focus-return model and
the screen geometry. `App` owns one optional quick window beside the regular
ones, so hiding it keeps the same `Mux` and PTYs, and it is never part of the
saved session. Its slide in and out follows the system motion preference; the
slide out is the slide in reversed, so a toggle mid-slide turns it around.
Slides start at the toggle because on macOS a window wholly off screen is
occluded and presents no frame. macOS placement uses logical AppKit points and
moves before resizing, so mixed screen scales cannot reinterpret the size.

`kettle quick-terminal` sends a `toggle_quick_terminal` activation request
with the usual idempotency key, so a lost reply cannot toggle twice. A Wayland
activation token travels only with that request, is consumed through the
Wayland bridge and is never logged.

Global hotkeys are scoped resources: Carbon handlers on the macOS main thread,
an X11 connection whose passive grabs end when the registration drops, and on
Windows a `quick-hotkey` worker thread owning a `RegisterHotKey` registration
(resolved on the UI thread against the active layout with `VkKeyScanW` and
`MOD_NOREPEAT`) that ends on `WM_QUIT` and calls `UnregisterHotKey` when
dropped. Native callbacks only enqueue a toggle. On Wayland a
`kettle-shortcuts` thread drives the GlobalShortcuts portal: a file lock
arbitrates between build primaries, request signals are subscribed before calls
and validated, repeats are gated until Deactivated, and desktop-owned trigger
text is bounded and sanitized. Wayland desktops without the portal keep the CLI
desktop-shortcut fallback.

## Process exits and persistent chrome notices

The UI applies exit policy only after ordered PTY EOF, or the bounded Windows
drain. A successful direct child closes `close-on-success` panes; failures and
`hold` panes keep their grids. `ProcessLaunch` keeps a clone of the actual
spawn command in memory (directory, invocation name, environment), so a held
pane restarts with the same pane id and placement; a failed spawn keeps the
old pane. That snapshot is never serialized or logged.

Persistent exit banners and config diagnostics reuse the update-toast painter.
Their rectangles are projected once for paint, hit tests, AccessKit and
`ctl ui_geometry`, and they reserve no terminal rows. Config diagnostics show
line numbers and key names but never values.
