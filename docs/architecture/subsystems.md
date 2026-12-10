# Desktop subsystems

Part of the [Architecture overview](../ARCHITECTURE.md). Context menus, plugins, settings, titlebars, background images, detachable tabs, session restore and shell startup.

## Terminator-parity subsystems

The per-pane right-click context menu supports
hover-to-highlight, disabled-row hiding, scrollable submenus, mnemonics,
and atomic config write-back via `persist_config_toggle`; its
**Preferences ▸** submenu wires 13 runtime toggles. `--check-config` echoes
opt-in keys, and an opt-in pre-commit hook (`.githooks/pre-commit`) catches
clippy / fmt / test / shellcheck / rustdoc regressions at commit time.
A submenu restores its parent's selected row and scroll position when it closes.
Hover goes through the pure `app/menu_pointer.rs`: a submenu row opens after a
200 ms dwell (a click or Right opens it at once), and an open submenu holds
while the pointer crosses its parent's other rows inside the triangle from the
pointer's last position to the side of the submenu it faces (the two corners
that bound the submenu seen from there, so a submenu that opened over its
parent, or that the pointer approaches from below, counts too), giving way
300 ms after the pointer leaves that triangle or comes to rest. A pointer off
every panel (off the window included, until it moves in the window again,
whatever its last position there was over) starts the same wait, and at its
end every submenu closes; a submenu opened from the keyboard, with a pointer
that was never over the menu, stays. A
pointer at rest sends no events, so `about_to_wait` wakes once at the pending
deadline
(`context_menu_pointer_tick`); nothing redraws until the hover changes.
Hovering a row that cannot run (a disabled Copy, an information line) leaves
the highlight where it was, so the lit row is always one Enter can run.
A pointer that leaves the menu's panels, or the window, with no submenu open
clears the highlight, as macOS and GTK menus do: the overlay and `ctl`
report no row (`usize::MAX`, `null`), Enter runs nothing, and the next arrow
starts from the first or last row. A menu opened under the pointer, as a
right-click opens it, counts as entered there, so a first motion off it
clears the highlight too. A pointer that was never over the menu, as with one
opened from the keyboard, leaves the highlight alone.
`place_context_menu` opens a menu below its anchor and flips it above when it
does not fit there, as GTK and macOS do. A right-click's anchor is the pointer,
and a menu too tall for either side slides onto the window. A menu opened
from the keyboard is anchored on the text cursor's line: too tall for either
side, it takes the roomier one and is held short enough to leave the line in
view (`ContextMenuSession::root_max_h`), and scrolls; with not one complete row
of room beside the line it does not open, rather than cover the line or run
off the window. A resize places it again beside the cursor's line once the
terminals have reflowed (`follow_line_menu`), closing it if no row fits; a
move closes its open submenus, which hung off its rows where they were, and
leaves lit the row that opened them (`place_menu_root`).
A right-click on a tab segment, native or through `ctl`, opens that tab's
menu (`open_tab_menu`): Rename Tab…, Duplicate Tab, Move Tab Left/Right and
Close Tab, as ordinary action rows. Like the terminal's menu it leaves an open
Find bar, and its search, in place (`close_modals_for_context_menu`). The menu records the tab by the panes it
holds (`ContextMenuSession::tab`), so a shell exiting meanwhile cannot
retarget it, and the menu closes once that tab is gone
(`dismiss_orphaned_tab_menu`, checked each event-loop turn).
`step_tab_menu_row` finds the tab wherever it has moved and `act_on_menu_tab`
runs the row on it: Close asks as the tab's ✕ does, Move uses
`Mux::nudge_tab` and leaves the active tab active,
and Rename and Duplicate bring the tab forward first. Close Other Tabs, a row
no action runs (`ContextMenuItem::CloseOtherTabs`), asks once with
`confirm_close` over all the other tabs' panes and busy count
(`other_tabs_close_scope`). The question records those panes
(`ConfirmAction::CloseOtherTabs { keep, panes }`), and on acceptance
`Mux::close_tabs_except` closes only them: a tab all of whose panes were asked
about closes whole, last first, a tab split since loses only its old panes, and
a tab opened since stays. The kept tab ends active.

Other additions:

- **kettle-remote crate** (SSH / Docker / Podman / kubectl / lxc
  detection) — drives per-pane title prefixes and the right-click "Clone
  session" entry. A detected context carries the options that select the
  endpoint (ssh port / ProxyJump / identity / config file; container client
  context, daemon address, namespace, config file, in-pod container) so the
  reconnect command reproduces the original session rather than whatever the
  client's defaults reach; an option that cannot be reproduced faithfully
  suppresses the menu entry instead. SSH keeps the last `-F` config path,
  the first login/port values, and splits a plain destination at its final `@`.
  Source-address/interface bindings and Match tags suppress cloning when their
  selection cannot be reproduced. SSH and container configuration paths must be
  absolute because the original client's working directory is not retained.
  Windows retains the cross-platform
  `sysinfo` snapshot. One coalescing worker owns process enumeration for all
  windows and wakes the event loop only after publishing a complete latest
  snapshot. The app polls on redraw, at most every 200 ms, so a blinking
  cursor keeps the scan running while a window sits idle; Linux and macOS
  therefore walk only the pane trees. Linux starts from known PTY child PIDs
  and follows bounded `/proc/<pid>/task/*/children` trees, including children
  created by non-leader threads. macOS follows `proc_listchildpids` from the
  same PIDs and reads argv from `KERN_PROCARGS2`. A buffer smaller than that
  argument area silently receives its tail, the environment, so the walk asks
  for the exact size first and treats a read that still fills the buffer as
  incomplete. Each scan is capped by 1 MiB per file or argument area, 4 MiB
  aggregate Linux argv, child-list and client environment content (whole
  argument areas on macOS), 4096 nodes, 1024 Linux task-file
  reads, bounded argv count/decoded bytes, and a 25 ms deadline; an
  incomplete scan never replaces the last applied state. An argv past the
  per-process caps holds back only its own pane, which keeps its previous
  state while every other pane still updates.
  Cwd is read on demand only for each pane's selected local foreground pid,
  while detected remotes, direct nonlocal clients, and nested WSL sessions
  suppress the misleading host cwd. Per-pane detection reuses scanner-owned
  BFS scratch, idle windows receive explicit redraw/title events, and
  Split/Duplicate consumes the cached foreground-shell result rather than
  walking processes on the input path. The public full-snapshot API remains
  available for one-shot callers. Reconnect launches a separate client pane
  directly with literal arguments and shell integration disabled. The executable
  path and original invocation name are separate: Unix preserves `argv[0]` for
  multicall clients. Linux's ` (deleted)` marker after an update resolves to
  the replacement at the original absolute path, preserving the invocation
  separately; if that file is missing, the original invocation is the fallback.
  During the bounded scan, Linux reads `/proc/<pid>/environ` and macOS reuses
  its already-read `KERN_PROCARGS2` buffer. Detection reads cached values, so
  environment capture shares the scan's aggregate byte and time limits.
  Only same-user clients can supply connection variables, with a 1 MiB
  per-process read limit. The retained allowlists are kubectl's `KUBECONFIG`; Docker's
  `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG`, `DOCKER_TLS_VERIFY`, and
  `DOCKER_CERT_PATH`; and Podman's `CONTAINER_HOST` and `CONTAINER_CONNECTION`.
  SSH and lxc capture no extra environment. Captured values override pane
  configuration; absent allowlisted variables are removed from the child.
  Unreadable, oversized, invalid, or cwd-dependent connection environments refuse
  reconnect through the existing failure notice instead of selecting defaults.
  This refusal notice uses the UI language; its diagnostic log stays in English.
  Debug output redacts captured values. Each reconnected pane owns its captured
  environment and invocation name in memory. Duplicate pane/tab, splits that
  clone the command, undo-close, and exit-action restart reuse those settings;
  live pane/tab moves carry them into the destination window. A split that
  falls back to the configured shell drops the client settings. Session and
  layout snapshots save reconnected panes with an empty command, so restore
  opens the configured shell without persisting private environment values or
  replaying a client against a different endpoint.
  Windows retains its current environment behavior. Treat detected process
  arguments as untrusted: validate fields against their specific character sets
  and a 512-byte limit, then reject controls again before direct spawning.
- **named-broadcast-groups subsystem** (`BroadcastScope` enum with
  per-tab / per-window / cross-tab named scopes). `App::set_broadcast_scope`
  is the only writer of a window's scope: the actions and the stale-group
  cleanup (`hoover_groups`, `hoover_mapped_groups`, run from redraw, close
  and title edits) go through it, so a change always redraws the window and
  resyncs the macOS menu's checkmark. It returns early when the scope is
  unchanged, which keeps the per-frame cleanup free. A source scan
  (`the_broadcast_scope_has_one_writer`) keeps it the only writer.
- **right-click drill-in submenu UX** (Theme + Profile + Preferences).
- **vertical tab strips** and a **wgpu offscreen-scene screenshot path**.
- **in-app Settings overlay** (`Ctrl+,`) with a full **interactive keybind
  editor** — a keyboard-navigable preferences panel with live persist + reload
  (see the dedicated subsection below).

Theme scheduling never queries IP geolocation or OS location services; solar
schedules use explicitly configured coordinates. Evaluate schedules from the
current wall clock so sleep does not turn them into elapsed-time countdowns.

Close-confirmation dialogs open with Cancel focused, and Enter activates the
focused button. While a dialog is open, consume its keyboard input before
application bindings or terminal input so another close chord cannot bypass it.
The shared confirmation layout centers a bounded panel in the owning window,
with a heading, consequence text, and equal-width buttons. It applies the
window scale once and keeps body text at least 14 logical pixels. Text wraps;
short windows scroll the body, or the whole dialog when its controls cannot
fit. Keyboard focus scrolls its button into view. Painting, pointer targets,
and accessibility use the same geometry.

A bounded shape pipeline serves player controls and confirmations without
enlarging terminal-cell instances. Its 32-instance buffer draws two ordered
ranges in the existing render pass: player shapes after lane images, and
confirmation shapes after all Settings text. Signed-distance shapes draw the
player's white icons without depending on terminal-font glyphs. The central
affordance uses a 48-logical-pixel circle and the same play geometry, with a
small rightward optical offset and vertically centered visible bounds. Its
visible triangle height is about 42% of the circle; transport Play and Pause
share an 18-logical-pixel visible height in a 24-pixel icon canvas. The larger
invisible hit targets remain independent of that icon canvas and of terminal
text size. Duration metadata reserves the longest timestamp before playback,
without exposing a seek action until a session exists. Elapsed-time digit
changes therefore keep the picture and controls in place. A dark strip
provides consistent contrast across themes; its thin seek track reveals the
handle on hover or drag. Progress follows the active theme accent, adjusted
only when necessary to retain 3:1 contrast against the strip. Playback
progress and hover update only shape instances, retaining prepared text.
Retained confirmation text follows that final range.
Settings retains its geometry and content beneath the dimming. Inactive dialogs
skip text preparation; closing clears their text once. Terminal quad instances
do not grow to carry modal styling.

Primary-button presses arm a button; only a release inside that same unchanged
button activates it. Dragging off, resizing, or losing focus cancels the press.
Space activates on release; Enter activates once on press. Closing-key repeats
and captured pointer releases remain consumed after dismissal. Outside clicks
never reach the terminal. Opening a question ends existing terminal mouse
gestures by sending each program its owed release once. A key release for a
press already sent to the terminal retains its terminal ownership. AccessKit
exposes a modal alert dialog, its heading,
description, and buttons; background nodes and queued background actions are
excluded until the question closes.

Closing uses `ask-before-closing` and samples each closed pane's PTY at close
time (`Terminal::foreground_job` compares master `tcgetpgrp` against child/leader
process groups in `modals.rs::sample_lone_pane_job`). Under the default `busy`
mode, idle shells close without asking across single panes, splits, and multiple
tabs; only panes actively running a non-shell command prompt. A pane whose PTY
cannot report a foreground job (`LonePaneJob::Unknown`) counts as running
unless OSC 133 shows its shell idle (`close_pane_job`). Close dialogs
offer a **Don't ask again** checkbox that persists `ask-before-closing = never`
on confirmation. `WindowEvent::CloseRequested` gates through
`titlebar_close_consults_policy`.

Use the tab rectangles produced by `App::tab_bar` for painting, hit-testing and
reorder targets. Do not reconstruct tab indices from an independently calculated
equal-width strip.

See [CHANGELOG.md](../../CHANGELOG.md) for the change-by-change history.

### Plugin system

```mermaid
flowchart TD
    accTitle: Lua plugin flow
    accDescr: init.lua registers callbacks with the Lua engine, the app fires events into it, and queued Lua commands run in app dispatch.
    A["init.lua (auto-load)"]
    A --> B["LuaEngine"]
    B -->|registers| C["kettle.on / notify / set_theme<br/>send_text / exec_action<br/>add_url_handler / add_menu_item"]
    B --> D["App.lua_engine"]
    D -->|fire_event| E["Startup · Bell · TabAdd · TabClose ·<br/>Output(bytes) ·<br/>PaneFocus(prev?, cur) ·<br/>TitleChanged(pane, str) ·<br/>UrlClicked(uri)"]
    D --> F["LuaCommand queue"]
    F -->|drain| G["App dispatch:<br/>SendText · ExecAction ·<br/>Notify · SetTheme"]
```

`lua-sandbox = safe` (default) nils unsafe stdlib APIs (os.execute,
io.open, etc); `trusted` mode opt-in. Neither of those is a containment
boundary — `kettle.send_text` types into the shell and a newline runs the
line — so `restricted` is the level for a plugin you have not read: it
refuses `send_text` and `exec_action` and leaves the rest working. See
[PLUGINS.md](../PLUGINS.md) for the Lua API.
The auto-loaded `init.lua` therefore shares the implicit-config trust policy:
its requested and resolved directories and opened leaf must reject untrusted
mutation. `--lua-script FILE` is explicit provenance and may intentionally run
a project-local or shared script. Both paths read once through a held handle
with a 4 MiB cap, so a path replacement cannot bypass the size decision.

Limit native Lua URL-pattern matching to a conservative work estimate of
2,000,000 units across the handler chain because the Lua instruction hook cannot
interrupt `string.match`. Skip malformed or over-budget patterns and continue
considering later handlers.

In safe and restricted VMs, the four public string pattern APIs use a shared
20,000,000-step budget for each top-level invocation or callback. The engine
resets it alongside the instruction watchdog, including for iterators retained
across callbacks. Matching, replacement scanning, and expanded output bytes
consume this budget. Exhaustion sets the watchdog's out-of-band flag, so
protected calls cannot hide it and runaway event callbacks are retired.
Trusted VMs retain Lua's native string functions.

### Settings overlay + interactive keybind editor

A keyboard-navigable, non-technical-friendly preferences panel — the overlay
evolution of the right-click **Preferences ▸** submenu. Opens via **Ctrl+,** or
right-click ▸ **Settings…**. `crates/kettle-ui/src/settings.rs` is the *pure*
catalogue (categories → fields, free functions over `&Config`, unit-tested
without a window); `app.rs` owns the live `SettingsNav` state + input routing +
persistence; `kettle-render` draws it through the **same menu pipeline**
(the menu chrome and menu text passes above). Every value edit writes straight to the
user's config via the atomic `persist_pref` → `persist_config_toggle` path and
live-reloads, so changes take effect without hand-editing the file. The
**Keybinds** category is a full interactive rebinder: activating a row captures
the next chord and appends a `keybind = <chord>=<action>` line via
`kettle_config::append_keybind`.

```mermaid
stateDiagram-v2
    accTitle: Settings overlay states
    accDescr: Settings opens to browsing, edits a value or records a key chord, saves each change to the config file, and closes with Esc.
    [*] --> Closed
    Closed --> Browsing: Ctrl+, / right-click ▸ Settings…
    Browsing --> Browsing: ↑/↓ select field · Tab/⇧Tab switch category
    Browsing --> EditValue: ←/→ step · Space/Enter toggle-or-cycle
    EditValue --> Browsing: persist_pref(key,value) → reload_config()
    Browsing --> Capturing: Space/Enter on a Keybind row
    Capturing --> Browsing: Esc cancels
    Capturing --> Browsing: chord → keybinds.insert + append_keybind()
    Browsing --> Closed: Esc
    Closed --> [*]
```

Categories are **Appearance · Background · Behavior · Search · Tabs · Graphics ·
Keybinds**; field kinds are **Toggle · Choice · Number · Keybind · Text**. Field
values are always read fresh from `Config`, so an external edit / live-reload is
reflected immediately, and an unknown catalogue key degrades to "—" rather than
panicking (`settings::read`, guarded by the `catalogue_keys_are_all_readable`
drift test). See [`docs/SETTINGS.md`](../SETTINGS.md) for the per-field reference.

Every Kettle list reads its movement keys from one table,
`crates/kettle-ui/src/list_keys.rs`: `list_move` for lists whose letters are
free (menus, Settings rows and search results) and `text_list_move` for lists
under a text field (the palette and the theme, layout and SSH pickers), which
leaves letters and the caret's Home and End to the field. `vim-menu-nav` adds
its letters there, so a new list gets the same keys by calling it. The same
module holds the page arithmetic (`page_rows`, `page_target`) that Settings,
the pickers and the menus share.

### Settings layout

`kettle-ui::settings` owns the field catalogue, descriptions, bounded search
editor and stable category/field identities. Search projects matching fields
in catalogue order; edits still use the original config key and persistence
path. `kettle-render::settings_layout` owns the centered panel, responsive
panes, visible rows, value chips, search field, grouped headings and pinned
footer rectangles. Rendering, mouse hit tests, inline editing/IME, AccessKit
bounds and `ctl ui_geometry` consume that layout with chrome font metrics,
independent of terminal cell scaling. Diagnostics expose category, row, chip,
label, description and search rectangles without the search query or values.

Narrow category strips reserve overflow-arrow rectangles with target category
indices. Pointer clicks and wheel notches resolve through `SettingsLayout`,
then apply the same category transition in `SettingsNav`. Short panels reduce
padding and omit the repeated title; the shortest panels place Search and the
category strip side by side. Group headings are omitted when needed to retain
a complete focused field. Picker geometry similarly reduces outer spacing to
retain its header and one result. The renderer uses `visible_resize_overlay`
for both size-chip text preparation and drawing, suppressing it under Settings
or a picker card. After a font-size action kettle-ui sets
`Overlay::resize_overlay_text` to the translated size and grid; the chip is
sized from the shaped text, and the same string is a polite live region.
The chip is static: the resize or font change that shows it draws it, and
`about_to_wait_inner` wakes once at its expiry (`resize_chip_wait`) for the
frame that erases it, rather than redrawing it at the ~30 fps animation tick.
Under `after-first`, `window_resize_chip` skips a resize that enters or leaves
fullscreen or maximized (winit's live state at each committed resize; macOS
reads fullscreen only) and clears a chip left up from before it. A commit at
the size the window already had leaves the chip as it is: a native fullscreen
exit that restores the saved frame commits that size twice.

### Settings geometry and sections

`kettle-render::settings_layout` receives device-pixel metrics, surface size and
an explicit backing scale. It lays out in logical pixels, then scales every
rectangle for painting, pointer input, inline editors, accessibility and ctl.
The panel uses 72% width (560-980 logical pixels) and 84% height (360-820), with
a 16-pixel surface margin. Font metrics do not determine the backing scale.

The UI catalogue keeps fields flat and records each section heading's first
field. Reordering preserves config keys, not numeric field positions. Search
projects fields in catalogue order and displays category headings instead of
section headings. Rendered `groups` and ctl groups contain visible-projection
`first_row` indices and full heading bands. AX search derives the category
from that row while retaining category-based node IDs; browsing sections use
a separate node kind and retain field IDs and inline editors as children.

Settings hints retain key/action pairs through wrapping and rich-text shaping.
The shaping cache includes runs, resolved colors, font metrics, width, height
and family, so a theme change with identical strings refreshes the hint inks.

### Per-pane titlebar

Renders ONLY when a tab has >1 pane (single-pane tab uses the OS
window title). Layout:

```
┌─────────────────────────────────────────────────┐  ← per-pane bar
│  [group] pane title   80x24   🔔                │     (top OR bottom
├─────────────────────────────────────────────────┤      per cfg)
│                                                 │
│              cell content                       │  ← cell-grid render
│              (shifted by bar height)            │
│                                                 │
└─────────────────────────────────────────────────┘
```

Three color variants based on broadcast state: transmit (focused
source), receive (a pane the broadcast reaches), inactive (idle). The
pane outlines follow the same roles: the sending pane solid in the
broadcast yellow, receivers dashed in it, the rest the divider colour.
`app::broadcast::BroadcastRoles` resolves them each frame from the
scope's targets for the outlines, the screen-reader descriptions and
`ui_geometry`. Click on the bar
focuses the pane; click again opens `EditPaneTitle`. `EditPaneGroup`
action edits the broadcast-group label.

The bar is chrome, so no press on it reaches the pane's program
(`press_pane_drag`, by `pane_titlebar_press`): the primary button arms a
pane drag, the secondary focuses the pane and opens the terminal menu, and
the middle button only focuses it, without pasting. The pointer is the
arrow over the bar and `Grabbing` while a drag carries a pane
(`pane_titlebar_cursor_icon`), ahead of a divider's resize cursor, since
the bar takes the press first. A second primary press on the same split
divider within 400 ms and four logical pixels on each axis runs
`Mux::equalize_split` on that split. Moving the divider during a resize
clears the first press and lets the next press start a new drag.

### Background image

```mermaid
flowchart LR
    accTitle: Background image pipeline
    accDescr: A worker decodes and optionally blurs the configured image, and a later frame installs it and draws it behind the panes.
    A["cfg.background_image<br/>+ background_blur"] --> B["Decode worker<br/>decode_bg_image_frames<br/>(bounded still / animated frames)"]
    B --> C["Optional box blur<br/>3-pass separable"]
    C --> D["Later render frame installs<br/>matching result<br/>cache key: path + blur radius"]
    D --> E["imgpipe"]
    E --> F["Render BEFORE pane<br/>backgrounds with UV-mode<br/>dispatch (stretch /<br/>tile / center / scale)"]
```

During rendering, `Renderer::request_bg_image_reload` submits decoding to a
worker keyed by `(path, blur_radius)`. `decode_bg_image_frames_with_blur`
decodes bounded still or animated frames (8192 pixels per edge, up to 128
animation frames and 128 MiB of animation RGBA) and applies the optional blur.
On a later frame, `apply_bg_image_worker_result` installs only a result matching
the pending job and current configuration. Successful results stay cached;
failed decodes are eligible for retry after three seconds. Frames render via
the cell-image pipeline. UV-modes + align-horiz/vert configurable.
See [CONFIG.md](../CONFIG.md) for wallpaper settings.

### Detachable tabs (Chromium-style live tear-off + re-dock)

Tab tear-off is a live, in-process move: the tab's panes — PTYs,
scrollback, running programs — transfer untouched into a new window in
the same process. The tear follows the Chromium model: it
happens **mid-drag at a distance threshold**, the torn window appears
instantly under the pointer, and a native move loop or manual-follow
carries it from there.

```mermaid
flowchart TD
    accTitle: Tab tear-off and docking
    accDescr: Dragging a tab far enough from the strip tears it into a new window, which docks into another strip or stays on its own when released.
    A["mouse-down on a tab"] --> B["detach::DragState FSM<br/>armed"]
    B --> C["CursorMoved drives it<br/>(distance = click-vs-drag,<br/>band distance = tear decision)"]
    C -->|"≥1.5×bar_h from the tab band"| D["Mux::detach_tab →<br/>open_window(AdoptTab)<br/>source size, cursor − grab"]
    D --> E["Native OS move on Windows/X11;<br/>manual-follow on macOS or<br/>when native handoff is unavailable"]
    E -->|"Moved or carrier CursorMoved"| G["dock hit-test vs sibling<br/>tab bands (z-order-verified<br/>on Windows) → insertion<br/>marker + translucency"]
    G -->|"release on a band"| H["attach_tab at the slot;<br/>emptied window closes via<br/>the pending_window_close funnel"]
    G -->|"release elsewhere"| I["independent window"]
    C -->|"Esc / focus loss<br/>before the tear"| F["cancel (tab stays put)"]
```

The dispatch paths use winit 0.30.13; platform acceptance includes a live
drag walkthrough in addition to portable geometry and ownership tests:

- **Tear threshold** is pure Euclidean distance from the tab *band*
  (`tear_threshold_crossed`), so the hysteresis is uniform in every
  direction and dragging along the strip still reorders.
- The torn window is positioned `cursor − grab` (grab = pointer offset
  into the dragged segment, frame-relative) and **re-anchored from the
  live `GetCursorPos` right before the handoff** — the pointer keeps
  sliding during the ~100ms window creation, and the Windows modal loop
  anchors at the *current* cursor.
- **Drop detection**: winit synthesizes a `WM_LBUTTONUP` to the torn
  window when the Windows modal loop exits (`WM_EXITSIZEMOVE`); on
  X11 the first client pointer event after the WM's grab ends serves
  the same role. Manual-follow commits on the carrier's real left release.
  A 120s `about_to_wait` failsafe abandons orphaned tracking.
- **Re-dock hit-testing** runs on the torn window's `Moved` stream
  (`WM_WINDOWPOSCHANGED` keeps firing inside the modal loop), preferring
  the live cursor over the frame+grab approximation everywhere a query
  source exists — `GetCursorPos` on Windows and x11rb
  `QueryPointer` on X11. The approximation alone misses: the WM anchors
  its move grab at the *press* position while `grab` is computed at
  *tear* time, a drift a session recording measured at 55-86px under
  Mutter — more than the whole band. The latched target's strip paints a
  cross-platform accent **wash + pane-edge border + capped insertion
  marker** (`kettle_render::tab_drag`); on Windows the dragged window
  additionally goes translucent (`WS_EX_LAYERED` + `LWA_ALPHA`, verified
  compatible with the wgpu flip-model swapchain); a hidden single-tab
  `auto` bar **materializes** while hovered so the drop target is
  visible.
- **Frozen-drag rescue (X11)**: a native handoff the WM accepts but never
  acts on (e.g. `_NET_WM_MOVERESIZE` racing a just-created, unmapped
  window) would leave the torn window frozen mid-air once the pointer
  leaves the capture-holding source window's bounds. An `about_to_wait`
  tick (`torn_drag_pointer_tick`, 16ms while active) therefore polls the
  real pointer, demotes a stalled handoff on
  travel-without-`Moved` evidence (a single incidental placement `Moved`
  is not proof of health), carries the torn window itself, and keeps the
  dock hit-test live. Commit-time revalidation distinguishes an
  Esc-cancel from a real drop by PHYSICAL button state — the X11
  `QueryPointer` button mask, the same tell the Windows release path
  reads via `GetAsyncKeyState` — because position heuristics cannot: Esc
  moves the frame, never the pointer, and the WM's restore `Moved`
  re-syncs any frame-anchor estimate before the commit event arrives.
- **Cursor + pre-tear affordance**: the OS cursor shows
  `Grab`/`Grabbing` for the whole armed/dragging gesture (first in the
  `sync_cursor_icon` priority chain so it cannot flicker mid-drag), and
  the reorder ghost's shadow/opacity escalate with `TabBar::tear_lift`
  (0→1 over the band-to-threshold distance) so the tear point is
  telegraphed instead of springing a new window unannounced.
- A **lone-tab** window's tab drags the whole window with dock tracking,
  without recreating its window or PTYs. On macOS both new tears and
  subsequent lone-tab gestures use manual-follow. AppKit's
  [`performDrag(with:)`](https://developer.apple.com/documentation/appkit/nswindow/performdrag%28with%3A%29)
  requires the original mouse-down event; winit's handoff receives the
  current mouseDragged event at Kettle's tear threshold. The lone-tab
  manual anchor is computed from the original press, and the threshold-crossing
  motion immediately moves the window and updates the insertion target.
  A coalesced first motion followed directly by release therefore needs no
  additional move event to complete docking. Windows/X11 retain native
  whole-window movement when available and the diagnostic manual-follow
  override is unset; an unavailable handoff falls back to manual-follow.
- Native macOS **caption drags** of a lone-tab window join the same dock
  tracking, including when `tab-bar = auto` hides its strip. Window-scoped
  AppKit observers qualify the original pointer event before a `Moved` event
  arms tracking; programmatic moves do not arm it. AppKit continues moving
  the window. A bounded pointer tick observes release or cancellation and
  closes an emptied donor through the normal window-dispatch funnel. These
  gestures never enter the failed-handoff manual rescue. Multi-tab captions,
  disabled detaching, `tab-bar = off`, and pointer-owning modals retain ordinary
  native movement. Both the client-release and polling paths revalidate a
  caption's final latch and cancellation before transferring its tab.
  Drag coordinates use one logical desktop on macOS, then convert into each
  target's physical client coordinates for the existing band hit-test.
  Windows and X11 keep their physical desktop coordinates.
- **Wayland** uses advertised data-device and toplevel-drag protocols on
  Winit's existing connection. A private per-drag MIME capability identifies
  same-process tabs; no tab data or filenames cross the drag source. New
  carriers attach before mapping; mapped lone windows attach after start and
  temporarily hide CSD to prevent its subsurfaces intercepting a rejoin.
  Cancel restores the original tab index, or keeps the carrier if its source
  closed. Unsupported compositors retain tear-at-release and the chooser.

The keyboard `move_tab_to_new_window` action (alias `detach_tab`)
performs the same live in-process move. `move_tab_to_window` opens the shared
keyboard-accessible menu with live same-process destinations. Rows share a
snapshot of the source tab's pane IDs; selection revalidates both windows and
resolves those IDs before using the existing docking path. Closing a destination
leaves the source intact. An emptied source closes normally.

On Wayland, `wayland` shares Winit's display but owns its protocol queue.
Its reader wakes the event loop after socket reads, including Winit-only reads;
it sleeps when idle. Recent native presses identify the source window and seat
for `xdg_activation_v1`. Requests retain both windows until completion, expire
after two seconds, and revalidate the destination before activation. Transfer
reveals the destination; only native focus events update focus while the source
remains open. Live-window checks take O(n log n) time and O(n) space.
A completed owned drag gives a two-second, one-use activation permit for its
recipient surface. A held primary press remains eligible until release;
multiple pointer seats use the chooser rather than guessing the press's seat.

External `text/uri-list` drops negotiate Copy only. At most two owned pipe
readers accept 1 MiB, 32 local paths and 16 KiB per URI within two seconds.
Parsing is linear in bounded input bytes and preserves Unix filename bytes.
Delivery rechecks the original pane, broadcast scope, input generation, modal
and preview focus, then uses the shared quoted/bracketed paste and video
receipt paths. Workers wake the event loop and are canceled and joined at
shutdown; an idle window has no drop polling timer.


Kettle no longer sends cross-process
handoffs (Unix SCM_RIGHTS socketpair + the JSON-file fallback), which
respawned shells rather than moving live PTYs. The deprecated `--tab-handoff`
and `--tab-handoff-fd` flags remain only to receive a handoff from an older
Kettle.

### Session restore

Per-pane working directory + tab/split tree are captured live as the
user works and atomically written to `session.json`. A pane's working
directory is the shell's last OSC 7 report, else the OS's read of the shell
process. Labels, splits, new tabs, and ctl all use that one value. The
session is **multi-window**: `Session` carries `windows: Vec<SWindow {
tabs, active, geometry }>` and restore reopens *every* window at its
(monitor-clamped) saved position. Replay on the next
launch follows `restore-session = auto` by default. On macOS, `auto` reads
`NSQuitAlwaysKeepsWindows` from the app's NSUserDefaults domain, then the global
domain. A true value keeps windows; false corresponds to the checked "Close
windows when quitting an application" box. If neither domain sets a value,
windows are kept. On Linux `auto` restores (no system setting exists; GNOME's
Ptyxis restores by default); on Windows it is false. `true` always enables
restore and `false` always opens fresh; legacy boolean spellings still work.
`--restore` enables restore for one launch and `--layout NAME` remains independent.
The session is saved only in restore mode, so a fresh window never clobbers a
saved layout. Privacy rules and crash recovery prompts do not change.

Only one process restores and writes the default session. Any launch with
arguments runs as its own process, and the activation lock cannot tell which
one owns the session: an `-e` or `--profile` process that starts first holds
it, and a bare launch it refuses then runs beside it with no lock. So the
owner holds `session.owner.lock` beside `session.json` from startup until it
exits (`DefaultSessionClaim`). Profile, `--new-process`, `-e`, `-d`,
quick-terminal and `--layout` launches never take it. A launch whose restore
mode is off takes it only once restore mode is on, so it cannot hold the
session it will not restore, and it creates no file meanwhile; it removes a
leftover output file only under a lock held for that and released. A launch
that finds it held is a secondary for life: no restore, no write, no cleanup
of either file, no sweep wake, and no takeover when the owner exits. Another
build's primary (#575) is the exception, as before: a newer build waits for it
to exit, then takes the lock. `default_session_restoring` (restore mode, then
ownership) gates the load and every save, and the content cleanup asks the
same claim, so they cannot disagree. An explicit `--restore` the launch cannot
honour opens fresh with a translated notification.

A `--config FILE` launch's default session is that file's own
(`launch_session_path`, chosen once at startup and given to the claim, the
writer and the load): `session-<digest>.json` beside `session.json`, the
digest being 32 hex digits of SHA-256 over the file's canonical path, with
the same `.content`, `.json.lock` and `.owner.lock` siblings and rules. A
`--config` that names the default config file keeps `session.json`.

Saving has three triggers. Gestures save at the end of dispatch: tab, split
and window changes, and every key-bound action except scrolling. A sweep
catches what no gesture announces (a `cd`, a divider, a window move, output)
at most every `SESSION_SWEEP` (2 s), on event-loop turns that run anyway. Any
window event except a redraw, and any user event, marks the session touched;
after every window's turn, a touched session whose sweep is not yet due asks
for one wake at the end of the interval (`SessionSweep`). The wake carries no
event and asks for nothing more, and an idle Kettle gets no events, so a
change before going quiet is written within 2 s and idle stays idle. Quitting
saves once more through the same gates and waits at most 1.5 s for the write.

Save Layout reuses the title editor's single-line field and all of its layout,
IME, hit-test, control-geometry and accessibility projections. It captures the
same multi-window snapshot as automatic saving, excluding the quick terminal,
and uses the named-layout writer with strict filename validation and visible
failure feedback. It does not change the current automatic save destination.
Profile launches use separate processes because configuration is application-wide.
The dropdown, native Shell submenu and palette share profile launch entries from
the shared profile inventory. The palette snapshots that cache and its readiness
when it opens, so ranking, row activation and geometry use the same list until
reopening. Inventory completion does not replace choices under the pointer.

Before creating any native window, renderer, or PTY, restore validates the
entire normalized session: at most 16 non-empty windows and 256 pane leaves,
with no surface above 32 Mi pixels and no more than 64 Mi pixels
across all restored windows. Every saved rectangle is clamped to the current
monitor layout. The first approved geometry is applied before native creation,
and restored windows remain hidden until a frame is presented, avoiding a
default-size flash and attacker-controlled partial restore.

```mermaid
sequenceDiagram
    accTitle: Session save and restore
    accDescr: The app sends save jobs to a writer thread that updates the session files under one lock, and the next launch reopens each pane in its folder.
    autonumber
    participant Shell as Shell (PTY)
    participant Core as kettle-core
    participant App as App (event loop)
    participant W as Session writer thread
    participant FS as session.json + session.content
    participant Next as App (next launch)

    Note over App,W: Gestures save at once
    App->>App: tab / split / window change, key-bound action
    App->>W: SaveJob (content key unchanged → Keep, else Write)

    Note over Shell,App: Changes no gesture announces
    Shell->>Core: output, OSC 7 cwd
    Core->>App: Wakeup user event → session touched
    App->>App: sweep due (2 s since the last)? sweep on this turn
    App->>App: otherwise ask for one wake at last sweep + 2 s
    App->>W: SaveJob from the sweep<br/>(streaming output at most every 30 s)

    Note over W,FS: One lock across both files
    W->>FS: session.json.lock, then session.json if its bytes changed
    W->>FS: session.content if its bytes changed<br/>(staged, synced, renamed, directory synced)
    W-->>App: SessionResave on a stale file or a failed save

    Note over Next,FS: Next launch, if it holds session.owner.lock
    Next->>Next: resolved restore-session OR --restore?<br/>(else open a fresh single-pane window)
    Next->>FS: read session.json, then session.content if its digest matches
    FS-->>Next: windows → tab trees + per-pane cwds
    Next->>Core: spawn shell per pane<br/>(working_directory = saved cwd)
    Note over Core,Next: Pane reappears in same<br/>tab/split/cwd as last exit
```

Four notable invariants preserved by this flow:

- **Durable private write** — `session.json` is staged beside its destination,
  synced, atomically replaced, and followed by a parent-directory sync. It is
  mode `0600` on Unix (including when replacing a permissive legacy file), and
  a symbolic-link destination is refused. A power loss cannot expose a
  truncated/partial JSON snapshot.
- **OSC 7 catchup** — kettle parses the shell's OSC 7 stream
  continuously, not just at startup; pane cwd updates the moment
  the user `cd`s.
- **No replay of failed spawns** — if a saved cwd is gone (deleted /
  unmounted), the pane spawns in `$HOME` and logs a warning instead
  of aborting the whole restore.
- **Two on-disk vintages** — `validated_restore_windows()` reads both the
  `windows` array and the legacy single-window top-level fields, and
  save dual-writes window 1 into those legacy fields, so an older
  kettle can still read a new `session.json`. (`resumed_inner` takes only
  the consumed-once CLI fields; a wholesale `mem::take` of the
  CLI-options struct would silently disable the `--layout` /
  `--restore` / `--tab-handoff` loads.)

See the [version history](../VERSION-HISTORY.md) for the shipped session-restore
hardening ledger.

## Disposable session content

`kettle-core::restore` snapshots the primary grid (including its history while
an alternate screen is active), generating printable text and SGR from cells.
The raw PTY stream is never persisted for this feature. Hyperlinks and other
controls cannot enter the snapshot. Validated UTF-8 cell boundaries and each
cell's grapheme mode preserve widths even across DEC 2027 changes; replay
generates its own mode controls, then restores the new shell's configured mode.
DECSCA protection is not SGR, so each row saves it as runs of cell indexes;
replay generates `CSI 1 " q` and `CSI 0 " q` around those runs and turns
protection off before the row ends, so nothing the new shell writes is
protected.
Rows, encoded bytes and pane/window counts
are bounded. `kettle-ui::session_content` stores a versioned, SHA-256-bound
sidecar next to the session layout through `kettle-state` private durable writes.
It writes version 2, whose rows are `[text, wrapped, cells, protected]`, and
also reads version 1, whose rows may lack `protected`. A loaded file of either
version is brought to the current form, with no protected runs where the file
had none, before the same validation.
The digest prevents applying an old sidecar to a changed layout; it is not an
authentication mechanism. Content remains untrusted and is validated again on
load. One coalescing writer thread serializes layout, content and
output-disable cleanup; an interrupted pair safely loses content rather than
applying it to another layout.

A save builds a `ContentKey` before it walks any grid, without a grid lock:
the layout hash, `restore-scrollback-lines` and `-remote`, the window order,
and per pane its id, output and geometry generations, whether it counts as
remote, and where its last remote session ended. The generations are sampled
first, so output racing a snapshot changes the next key rather than hiding in
this one. `ContentThrottle` then decides: the exit save, a stale file, the
first save and a changed binding (layout hash or either setting) write; an
unchanged key keeps the file (`ContentJob::Keep`, no grid walk); a sweep that
sees the previous sweep's key writes, because the output went quiet; a save 30
seconds after the last write writes; anything else is put off and asks for the
sweep's wake. Gestures follow the same rules except the quiet one, so they
cannot bypass the interval. The writer's single pending slot folds jobs: a
newer session wins, and a `Keep` never replaces a `Write` or `Remove` still
waiting. The writer holds the content file it last wrote open, with its size,
time and a digest of its bytes; a `Write` of the same bytes to the same file is
skipped, and a `Keep` that finds the file deleted or replaced reports it.

Both files are written under one hold of `session.json.lock`, so another
writer cannot pair its layout with this content in between. A lock timeout or a
failed `session.json` write changes neither file; a failed content write
removes the old content only when `session.json` was just replaced. A stale
file or a failed save sets a flag the next save reads, taking a fresh snapshot,
and wakes the UI thread (`UserEvent::SessionResave`), at most three failures
in a row.

With `restore-scrollback-remote = false`, a remote pane saves no rows. When a
pane stops counting as remote (or restore replays output saved as remote), it
records the document row just past the bottom of its primary screen
(`kettle_core::restore::primary_end_row`, numbered from
`Grid::history_origin`). Rows before it stay out of the saved output while any
of them remains in the grid, and rows after it save as local
(`snapshot_from`). Rows leave only from the grid's old end: eviction, a
scrollback clear, or a reset.

Restore consumes content in window, tab and DFS leaf order. Each terminal
parses validated content and a localized divider before its PTY reader or child
starts, then resets attributes for the fresh shell. Restored rows therefore use
the normal grid, scrollback, search, selection, accessibility, control geometry
and IME paths. No chrome or terminal rectangle changes. A successful startup
restore removes its sidecar; later session saves capture the current grid again.

Off Windows, `kettle-core::term::seed_restored_content` then arms a one-shot
restore clear guard in the vendored engine (`term/restore_clear_guard.rs`) at
the cursor row below the divider. The anchor is a stable row identity
(history origin plus history size plus screen line), which ED 3's history
purge leaves unchanged, stamped with the grid geometry. The first ED 2 on the
primary screen with the cursor at the home position consumes the guard: it
erases from the anchor row down and puts the cursor there, so a startup
`clear` in any of its byte orders keeps the restored rows in view. ED 3
never touches the guard. Any other erase (ED 0/1, ED 2 away from home, ISO
or DEC selective erase), a primary-screen scroll, the alternate screen, RIS,
DECALN, DECCOLM and the first OSC 133 A prompt mark (applied in wire order,
inside a synchronized update too) disarm it, after which the
engine behaves as upstream. User input reaches it through an atomic flag:
`Pane::record_user_input`, which every user-input writer calls, sets it
without locking the terminal, and the engine reads it under the terminal
lock when it next parses output, decides an ED 2 or resizes. Focus reports
bypass that path and do not disarm. A resize before any output re-anchors
to the reflowed cursor row; after output it disarms, and a geometry change
that bypassed `Term::resize` fails the stamp check and falls back to the
upstream clear. Windows stays unarmed because ConPTY's repaint behaviour has
not been verified against the guard.

System appearance is observed independently of a window's rendered palette.
Linux appearance and reduced motion share a bounded XDG Settings worker
transport (`kettle-ui/src/portal_settings.rs`): subscriptions precede snapshots,
owner changes invalidate state, and retries and shutdown stay off the UI thread.
Reduced motion reads `org.freedesktop.appearance reduced-motion`; only where the
portal has none does `motion::SystemMotion` start a second watch, on GNOME's
`org.gnome.desktop.interface enable-animations` through the same portal
(`Preference::resolve`). Where the portal has neither key, or there is no
portal, a GNOME-like session (`XDG_CURRENT_DESKTOP`) reads GNOME's own switch
with the first `gsettings` on an absolute `PATH` entry that the process may
run (as `faccessat` decides it for the effective user) and that starts: the
search moves past one that cannot be started, such as a script whose
interpreter is missing, all within the read's deadline and stop, so an
unusable one earlier in `PATH` cannot hide a working one. The search yields
one item per `PATH` entry, hit or miss, and the deadline and stop are checked
before each entry is looked at, so a lookup held past either (a hung mount)
is the last one that search starts. The one that ran
is kept for the refreshes until it no longer starts; one that never started
is not kept, so each refresh searches again and finds a later fix
(`motion/gnome_local.rs`, `Preference::linux`). Finding `gsettings` and the read run on the watch's
own thread. The first answer is due two seconds after the watch starts,
lookup included, and is no longer pending then even if the thread is still
held in the filesystem; each later read has two seconds and 64 bytes of
output. A read's child is killed and reaped when it overruns or the watch is
dropped, and no child starts past a read's deadline or after the stop. The
read is repeated every 30 seconds so a change applies, and a failed one keeps
the last answer. Dropping the watch never waits on the filesystem: it stops
the thread and joins it within half a second, and otherwise leaves a thread
held in a lookup or spawn to end on its own. A watch distinguishes a pending first answer, which holds motion
back until the desktop answers or a bounded call fails, from an unavailable
one. Under `auto` the portal watch starts on the first event-loop turn, the
portal's GNOME watch as soon as the portal says it has no `reduced-motion`,
and the local read once neither has an answer (`SystemMotion::prepare`), so
that wait ends before the first motion. A desktop that says nothing allows
motion.
That worker and every other session-bus connection Kettle opens itself (global
shortcuts, notifications, the image viewer and file-manager hand-offs) connect
through `kettle-ui/src/dbus_bound.rs`, which reads each message's 16-byte
primary header first and discards a message declaring more than 64 KiB before
zbus sizes a buffer for it (one declaring more than the protocol's 128 MiB
still ends the connection); the AccessKit screen-reader connections are opened
inside that crate and are not covered (see `docs/AUDIT-DEFERRED.md`).
macOS observes system appearance separately because forcing NSWindow appearance
to match the palette suppresses winit's window appearance notifications.
Both sources enter the existing theme synchronization and all-window redraw
path; colour-scheme reports use the resulting palette's lightness.

## Automatic shell startup and command outcomes

`kettle-ui::shell_integration` extends the core `shell_startup` launch additions
with immutable files verified by `owned_dir`. It composes with agent startup,
clears borrowed launch state at each shell's bootstrap, and loads the canonical
bundled hooks. No startup files belonging to the user are changed.
The per-file verification read limit is 64 KiB, covering the Fish integration.
Startup variants are content-addressed. Under the install lock each launch
refreshes the verified directory's mtime; cleanup preserves every variant used
within 24 hours and up to four older variants. The recent variants take priority
over the count limit because starting shells may still reference them.

Automatic Bash uses `--posix` and `ENV`, with `--login` for actual login shells.
Its startup file disables POSIX mode and `inherit_errexit`, restores the user's
`ENV`, clears exported helpers, then sources the login profiles or interactive
rcfile according to the invocation flags before loading hooks. User startup is
sourced at top level so its declarations retain their normal scope. macOS system
Bash 3.2.57 ignores this `ENV` route and reads normal startup even with `--posix`;
Kettle leaves `/bin/bash` and `/usr/bin/bash` untouched there. Those shells retain
login state and logout processing and can use manually installed hooks.
Fish removes only Kettle's entry from the current `XDG_DATA_DIRS`, preserving
changes from earlier user snippets. Zsh wrappers accept readable text or compiled
`.zwc` startup files, as the core `.zshenv` wrapper does.

The core reader stores bounded known command outcomes separately from prompt
navigation, anchored to primary-grid document rows at command start. The UI
captures outcomes into render snapshots and returns target monotonic prompt rows
from `Terminal::jump_to_prompt_row` so prompt jumps trigger a bounded 450 ms
arrival wash (or a wake-once static tint under `reduce-motion`) without shifting
text layout. `scrollbar::command_tick_rect` places a tick across the scrollbar's
column alongside a 2 px left-gutter exit-status bar on visible command rows
(contrast-checked theme green on zero, red on non-zero). Settings switches and
`auto` scrollbars ease via cubic ease-out (`140 ms` / `120 ms`) when motion is
allowed and snap with zero idle wakeups once settled; the resize chip remains
static and wake-once. `kettle_render::pane_scrollbar_geometry` gives that
column, the thumb and the pointer's hit strip to rendering, the pointer,
AccessKit and control diagnostics alike, so each sees the bar as it is painted,
widened or not. Terminal grid, text hit tests and IME layout do not change.
