# Desktop subsystems

Part of the [Architecture overview](../ARCHITECTURE.md). Context menus and
pickers, dialogs, modal input, key routing, bells and notifications, remote sessions,
plugins, Settings, pane titlebars, background images, detachable tabs, session
restore, system appearance and shell startup.

## Context menus

Hover, Enter and the arrows go through pure functions in
`app/menu_pointer.rs`, so menu behaviour is testable without a window:

- A submenu row opens after a short dwell (a click or Right opens it at once),
  and uses a shorter warm dwell while browsing sibling submenus right after
  closing one. An open submenu stays while the pointer crosses its parent's
  rows inside the triangle from the pointer to the submenu's facing side,
  switching after a delay at rest or a brief stray grace if an active diagonal
  approach turns away. Straight vertical or away motion off an open parent row
  closes the submenu and highlights the hovered row immediately. A pointer at
  rest sends no events, so `about_to_wait` wakes once at the pending deadline
  (`context_menu_pointer_tick`).
- The lit row is always one Enter can run: hovering a disabled row leaves the
  highlight where it was. A pointer leaving the menu with no submenu open
  clears the highlight, as macOS and GTK menus do, and `ctl` then reports no
  row. A menu opened from the keyboard, with the pointer never over it, keeps
  its highlight.
- A submenu restores its parent's selected row and scroll position when it
  closes.

`place_context_menu` opens a menu below its anchor and flips it above when it
does not fit, sliding a too-tall menu onto the window. A right-click anchors
on the pointer. A keyboard-opened menu anchors on the text cursor's line, keeps
that line in view (`ContextMenuSession::root_max_h`) and does not open at all
without room for one complete row; after a resize it is placed again beside
the reflowed line (`follow_line_menu`).

A tab's menu (`open_tab_menu`) records the tab by the panes it holds
(`ContextMenuSession::tab`), so a shell exiting meanwhile cannot retarget it,
and it closes once that tab is gone (`dismiss_orphaned_tab_menu`). Close Other
Tabs asks once over the other tabs' panes and records them
(`ConfirmAction::CloseOtherTabs`); on acceptance `Mux::close_tabs_except`
closes only those panes, so a tab opened since stays.

Ancestor menus keep their anchors while a submenu is open. The app hands each
panel to the renderer in stacking order, and pointer input, AccessKit bounds
and `ui_geometry` use the same geometry; AccessKit nests the child Menu under
the expanded parent MenuItem. A row that toggles a setting carries a
`MenuToggle` (check box or radio), and its painted marker (`✓ `, `● `, `○ `)
is built from the same state. AccessKit gets MenuItemCheckBox or
MenuItemRadio, and a row's shortcut is also its description, because the
locked AccessKit adapters do not pass the shortcut to the platform. On macOS
both toggle roles become plain AXMenuItems, so the accessible name keeps the
painted marker (`MENU_TOGGLE_MARK_IN_NAME`). Separators stay out of the tree,
because AccessKit's only separator role is an AXSplitter on macOS.

### Command palette and pickers

The palette ranks a query against the shown label and, outside English,
against the English label too, so a command name from the docs still finds
its command. Rows rank by match quality, then commands with a shortcut, then
shorter labels, then registry order. A command's description
(`palette::description`) is searched only by a longer query that matches few
labels strongly. The empty palette groups commands under heading rows; a
query stays flat. Selection counts commands, not rows, and
`kettle_render::menu_row_option` and `menu_option_row` convert between the two
for paint, presses, accessibility and `ctl ui_geometry`. The open picker is
laid out once, by `open_picker_menu`, and paint, hit tests, accessibility and
ctl all read that layout.

Every list reads its movement keys from `crates/kettle-ui/src/list_keys.rs`:
`list_move` for lists whose letters are free (menus, Settings rows, search
results) and `text_list_move` for lists under a text field (the palette and
pickers), which leaves letters, Home and End to the field. `vim-menu-nav` adds
its letters there, and the module holds the page arithmetic the lists share.

## Dialogs

Confirmation dialogs share one layout: a bounded panel centered in the owning
window, applying the window scale once, wrapping text and scrolling when the
window is short. Painting, pointer targets and accessibility use the same
geometry, and AccessKit exposes a modal alert dialog with the background
excluded until it closes.

- A dialog consumes keyboard input before application bindings or terminal
  input, so another close chord cannot bypass it. Close confirmations open
  with Cancel focused.
- A primary press only arms a button; the release inside the same unchanged
  button activates it. Dragging off, resizing or losing focus cancels the
  press. Space activates on release, Enter once on press.
- Outside clicks never reach the terminal. Opening a question ends terminal
  mouse gestures by sending each program the release it is owed.

Closing follows `ask-before-closing`. Under the default `busy` mode each pane's
PTY is sampled at close time (`Terminal::foreground_job` compares the master's
`tcgetpgrp` with the child's process group); idle shells close without asking
and only panes running a command prompt. A pane that cannot report a
foreground job counts as running unless OSC 133 shows its shell idle
(`close_pane_job`). `WindowEvent::CloseRequested` gates through
`titlebar_close_consults_policy`.

Tab painting, hit testing and reorder targets use the rectangles from
`App::tab_bar`; never rebuild tab indices from a separately computed strip.

## Modal input

Popups, pickers, Settings, title editing and the search bar are App-owned
modals, distinct from pane input. Native and control input enter the same
dispatchers.

- **Transient popups** (context menus, the palette, pickers, SSH, title
  editing, quick-select hints) share one outside-press dispatch that consumes
  the dismissing click, so it never reaches terminal selection, mouse
  reporting, pane focus or chrome. The context menu keeps its platform
  convention: an outside right press dismisses it and reopens it there.
- **The search bar owns the keyboard but not the pointer.** It is a reserved
  lane below the grid, so `App::any_modal_open` includes it while
  `App::pointer_modal_open` does not; both derive from one `non_search_modal`
  list so they cannot drift. `search_pointer_route` decides each pointer
  event by geometry for native and control input alike. An open bar follows
  pane focus (`retarget_search_to_focus`). Opening the lane pushes rows into
  history; `WindowState::search_lane_pushed` counts them per pane, and closing
  takes back only those rows, so lines above the lane stay put.
- **One text editor.** Modal fields and search share
  `kettle-ui::text_editor::TextEditor`: a bounded single-line UTF-8 string
  edited by grapheme, with undo. `kettle-render::text_field` shapes the field
  once, and selection, caret, scrolling, pointer stops and IME placement
  (preedit included) all come from that shaped projection, never from
  estimated widths.
- **Pickers** share one card whose header and rows serve paint, pointer,
  ctl, AccessKit and the IME caret. A hover selects a row only after the
  pointer really moves (`PickerView::pointer_seen`), so rows scrolling under a
  still pointer are never selected, and the theme picker previews a hovered
  theme only after the pointer rests on it.
- **The SSH launcher** builds its rows from one model (`SshRow`), which
  painting, keys, the pointer and AccessKit all read. `~/.ssh/config` is read
  through `kettle_state` only when the launcher opens and is never persisted.
  Every launch is `ssh -t -- <target>` and refuses a target that
  `is_valid_ssh_target` rejects. Saving a host (`upsert_ssh_host`) checks a
  `HostExpect` against the file under its lock, so a hand edit not yet
  reloaded is refused rather than overwritten.

Accessibility follows two rules. A node with a selected state never acts on a
`Click`, because AccessKit's adapters turn selecting an item into the same
`Click` a press sends; picker options and Settings rows only highlight, and a
separate Choose or Change button, bound to the highlighted result, acts. And a
node is bound to its target, not its place: its id hashes what it acts on
(`accessibility_bound_id`, `ContextMenuRow::a11y_key`), so a request queued
against an older tree names a node the current view lacks and is dropped
instead of acting on whatever took that place.

## Key routing and broadcast

A key goes to Kettle or to the program through one App helper, shared with
the `dispatch_keybind` control route (which reports `terminal_fallthrough`
instead of writing PTY bytes). A trigger the config binds itself
(`Config::keybinds_declared`) is always Kettle's.

- **Adaptive directional focus** applies only to a physical non-macOS
  `Alt+Arrow` keybind. `Mux::pane_in_direction` uses the same edge-overlap
  geometry as `focus_dir`: a real neighbour takes focus, and an outside edge
  passes the chord to the PTY. Zoom collapses the layout to one pane, so a
  zoomed tab passes it through. Once a repeated press reaches the PTY, a
  press/release ledger keeps its release there too.
- **Program-owned keys** (`keybind-yield = auto`) extend that helper. Some
  default (trigger, action) pairs carry a rule (`program_key_rule`):
  `Shift+Arrow` resize goes to the program first; prompt jumps, scrolling,
  `Shift+Home/End` and tab switching go to it only when Kettle's action would
  do nothing and the view is at the bottom; pane focus goes to it when no pane
  lies that way and the keyboard mode encodes the chord distinctly
  (`chord_reaches_program_distinctly`). The decision reads one
  `KeyboardClaims` snapshot: a program owns the keyboard on the alternate
  screen, with mouse reporting, or with a keyboard protocol away from the
  prompt (`shell_at_prompt`). Process names are never consulted, so a program
  reached over ssh is recognised by the modes it sets. Nothing yields while
  broadcast is on.

Broadcast input (`BroadcastScope`: tab, window or a named group) is App-side
target selection. On every keystroke the App walks
`compute_broadcast_targets` and encodes the key for each target's own
keyboard mode, then queues the bytes to each pane's input worker. Modified
Enter before a program negotiates a keyboard protocol samples each pane's
line discipline and foreground process group (OSC 133 state on Windows); only
an allowlist of known agent composers gets the unnegotiated form, and anything
else fails closed to plain Enter. `App::set_broadcast_scope` is the only writer
of a window's scope (a source scan, `the_broadcast_scope_has_one_writer`,
enforces it), so every change redraws and resyncs the macOS menu's checkmark.
The Shell menu and the context menu share one row table
(`app::broadcast::broadcast_rows`).

## Bell and notifications

The visual bell is per pane. `drain_events` stamps each ringing pane in
`WindowState::bell_flashes`, and the frame builder turns each stamp into a
`PaneView::bell_flash` ramp that `kettle-render` washes over only that pane.
`bell_flash_alpha` converts the configured CIE L* step
(`bell-flash-intensity`) into a linear-light alpha (`perceptual_wash_alpha`),
so every theme moves by the same visible amount. The flash respects
`motion_allowed`; the focused-bell mark does not. A bell in the focused pane
sets `Pane::focused_bell`, which marks the tab, the pane titlebar and, with no
tab strip, the native title. A key, IME commit, paste or pointer press in the
pane clears it (`record_bell_answer`), as does focus leaving the pane
(`App::sync_focused_bell`); OS window focus does not.

Program notifications (OSC 9, OSC 777, `kettle.notify`) go to
`App::notify_from_program`, which sanitizes the text and source title
(`notification_router::sanitize_text`). `notification_router::Router` folds a
burst from one source into its newest message with a count, suppresses
identical repeats, and then `route` picks a toast when some Kettle window is
focused or the desktop when none is. A toast joins the window's
`notification_toast::ToastQueue` (one visible, a few waiting, the visible one
never evicted) and shares the update toast's painter and `ToastClock`; hover
or assistive focus pauses its fade. A desktop delivery is remembered
(`PendingDesktop`), so one the backend refuses comes back as a toast in its
window. No path logs or stores notification text. The desktop worker itself is
under [Shared workers](threading.md#shared-workers).

Update toasts keep delivery separate from update policy. A receipt and an
expiring claim per update state live in `update-toasts.json` under their own
lock, so a download cannot block delivery. I/O runs off the event loop, and
only a presented foreground frame acknowledges a toast, so an interruption
before that can replay it but never loses it. Late receipts never erase a
newer claim, and closing a window releases its unpresented claim.

## Remote sessions

`kettle-remote` detects SSH, Docker, Podman, kubectl and LXC clients in a
pane's process tree. Detection drives per-pane title prefixes and the
reconnect ("Clone session") entry.

- A detected context keeps the options that select the endpoint (SSH port,
  ProxyJump, identity and `-F` config; container context, daemon address,
  namespace, config and in-pod container), so reconnecting reaches the same
  place, not the client's defaults. An option that cannot be reproduced, such
  as a source-address binding or a relative config path, hides the entry.
- Same-user clients' connection variables are captured from an allowlist
  (`KUBECONFIG`, the Docker `DOCKER_*` and Podman `CONTAINER_*` connection
  variables). Captured values override pane configuration, and absent
  allowlisted variables are removed from the reconnect child. An unreadable or
  invalid environment refuses reconnect rather than selecting defaults. Debug
  output redacts the values, and session files save reconnected panes with an
  empty command, so private values are never persisted.
- Reconnect spawns the client directly with literal arguments and shell
  integration off. The executable path and the invocation name are kept
  apart, so a multicall client keeps its `argv[0]`; on Linux a binary marked
  ` (deleted)` after an update resolves to its replacement at the same path. Detected arguments are untrusted: each field is checked
  against its character set and size, and controls are rejected again before
  spawning.

One coalescing worker enumerates processes for all windows and wakes the event
loop only after publishing a complete snapshot; the app polls it at most every
200 ms. Linux walks only the pane trees, from the PTY child PIDs through
`/proc/<pid>/task/*/children`; macOS uses `proc_listchildpids` and reads argv
from `KERN_PROCARGS2`, asking for the exact size first, because a smaller
buffer silently receives the environment instead. Windows uses a `sysinfo`
snapshot. Each scan is bounded in bytes, nodes and time, and an incomplete scan
never replaces the last applied state. The working directory is read on demand
only for a pane's local foreground process, and a detected remote suppresses
the misleading local one.

## Plugin system

```mermaid
flowchart TD
    accTitle: Lua plugin flow
    accDescr: init.lua registers callbacks with the Lua engine, the app fires events into it, and queued Lua commands run in app dispatch.
    A["init.lua (auto-load)"]
    A --> B["LuaEngine"]
    B -->|registers| C["kettle.on / notify / set_theme<br/>send_text / exec_action<br/>add_url_handler / add_menu_item"]
    B --> D["App.lua_engine"]
    D -->|fire_event| E["Startup · Bell · TabAdd · TabClose ·<br/>PaneClose · Output(bytes) ·<br/>PaneFocus(prev?, cur) ·<br/>TitleChanged(pane, str) ·<br/>UrlClicked(uri)"]
    D --> F["LuaCommand queue"]
    F -->|drain| G["App dispatch:<br/>SendText · ExecAction ·<br/>Notify · SetTheme"]
```

[PLUGINS.md](../PLUGINS.md) is the Lua API, and [Lua](threading.md#lua) covers
the engine's queues and limits. `lua-sandbox = safe` (the default) removes
unsafe standard-library functions, and `trusted` keeps them. Neither is a
containment boundary, because `kettle.send_text` types into the shell, so
`restricted` is the level for a plugin you have not read: it refuses
`send_text` and `exec_action`.

The auto-loaded `init.lua` follows the implicit-config trust policy: its
directories and file must reject untrusted changes. `--lua-script FILE` is
explicit provenance and may run a project-local script. Both are read once
through a held handle with a size cap.

The Lua instruction hook cannot interrupt `string.match`, so pattern work is
budgeted separately. URL-handler matching has a work estimate across the whole
handler chain and skips malformed or over-budget patterns. In safe and
restricted VMs the string pattern functions share a step budget per top-level
call; exhausting it sets the watchdog's flag, which protected calls cannot
hide, and retires the runaway callback.

## Settings

Settings (`Ctrl+,` or right-click ▸ Settings…) is an overlay drawn through the
menu pipeline. `crates/kettle-ui/src/settings.rs` is the pure catalogue of
categories and fields, as functions over `&Config` tested without a window.
The App owns the live `SettingsNav` state, input routing and persistence. Every
edit goes through `persist_pref` → `persist_config_toggle`, which writes the
user's config atomically and live-reloads. The Keybinds category captures the
next chord and appends a `keybind = <chord>=<action>` line with
`kettle_config::append_keybind`. [SETTINGS.md](../SETTINGS.md) is the field
reference.

```mermaid
stateDiagram-v2
    accTitle: Settings overlay states
    accDescr: Settings opens to browsing, steps or toggles a value, edits numbers or text inline, opens the background file picker or records a key chord, saves each change to the config file, and closes with Esc.
    [*] --> Closed
    Closed --> Browsing: Ctrl+, / right-click ▸ Settings…
    Browsing --> Browsing: ↑/↓ select field · Tab/⇧Tab switch category
    Browsing --> EditValue: ←/→ step · Space/Enter toggle-or-cycle
    EditValue --> Browsing: persist_pref(key,value) → reload_config()
    Browsing --> InlineEdit: click / Space/Enter / 0–9 on number or text
    InlineEdit --> Browsing: Esc cancels · Reset discards draft and resets
    InlineEdit --> EditValue: Enter or click away commits
    Browsing --> FilePicker: click / Space/Enter on background image
    FilePicker --> Browsing: cancel
    FilePicker --> EditValue: path chosen
    Browsing --> Capturing: Space/Enter on a Keybind row
    Capturing --> Browsing: Esc cancels
    Capturing --> Browsing: chord → keybinds.insert + append_keybind()
    Browsing --> Closed: Esc
    Closed --> [*]
```

Values are always read fresh from `Config`, so an external edit shows at once,
and an unknown catalogue key shows "—" instead of panicking (`settings::read`,
guarded by `catalogue_keys_are_all_readable`). The catalogue keeps fields flat
and records where each section heading starts; reordering keeps config keys,
not field positions. Search projects matching fields in catalogue order and
still edits through the original key.

`kettle-render::settings_layout` owns the panel's geometry: it lays out in
logical pixels from an explicit backing scale (never inferred from font
metrics) and scales every rectangle once. Rendering, hit tests, inline editing
and IME, AccessKit bounds and `ctl ui_geometry` all consume that layout, which
uses chrome font metrics independent of terminal cell size. Diagnostics expose
rectangles but never the search query or values. Short panels drop padding,
the repeated title and group headings before they drop the focused field. The
hint text's shaping cache keys on colours too, so a theme change with the
same strings still refreshes the hint inks.

The size chip after a resize or font-size change is static: the change that
shows it draws it, and the event loop wakes once at its expiry
(`resize_chip_wait`) to erase it. Under `after-first`, a resize that enters or
leaves full screen or maximized shows no chip.

## Per-pane titlebar

A tab with more than one pane draws a titlebar per pane (a single-pane tab
uses the window title):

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

Bars and pane outlines take their colours from the pane's broadcast role:
transmit (the focused source), receive (a pane the broadcast reaches) or
inactive. `app::broadcast::BroadcastRoles` resolves the roles once per frame
for the outlines, screen-reader descriptions and `ui_geometry`. A click
focuses the pane and a second click edits its title; `EditPaneGroup` edits the
broadcast-group label.

The bar is chrome, so no press on it reaches the program
(`pane_titlebar_press`): the primary button arms a pane drag, the secondary
opens the terminal menu, and the middle button only focuses, without pasting.
A double press on a split divider runs `Mux::equalize_split`.

## Background image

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

`Renderer::request_bg_image_reload` hands decoding to a worker keyed by path
and blur radius, and `decode_bg_image_frames_with_blur` decodes bounded still
or animated frames. On a later frame `apply_bg_image_worker_result` installs a
result only if it matches the pending job and the current configuration.
Failed decodes may retry after a short delay. [CONFIG.md](../CONFIG.md)
covers the wallpaper settings.

## Detachable tabs

Tearing off a tab is a live, in-process move: its panes, PTYs, scrollback and
running programs move untouched into a new window in the same process. As in
Chromium, the tear happens mid-drag at a distance threshold, the new window
appears under the pointer, and a native move loop or manual follow carries it
from there.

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

- **Tear threshold.** Pure Euclidean distance from the tab band
  (`tear_threshold_crossed`), so dragging along the strip still reorders.
- **Placement.** The torn window goes to `cursor − grab` and is re-anchored
  from the live pointer just before the native handoff, because the pointer
  keeps moving while the window is created.
- **Drop and dock.** Re-dock hit tests run on the torn window's `Moved`
  stream and prefer the live pointer (`GetCursorPos` on Windows, x11rb
  `QueryPointer` on X11): a window manager anchors its move at the press
  position, not the tear position, so the frame-based estimate can miss the
  band entirely. On Windows the end of the modal move loop delivers the
  release; on X11 the first client pointer event after the grab ends does.
  Commit-time checks tell an Esc cancel from a drop by the physical button
  state, because Esc moves the frame but not the pointer.
- **Frozen-drag rescue (X11).** A window manager can accept a native move
  handoff and never act on it, for example when `_NET_WM_MOVERESIZE` races a
  just-created window. A pointer tick (`torn_drag_pointer_tick`) detects
  pointer travel without `Moved` events, demotes the handoff and carries the
  window itself.
- **macOS.** AppKit's
  [`performDrag(with:)`](https://developer.apple.com/documentation/appkit/nswindow/performdrag%28with%3A%29)
  needs the original mouse-down event, which winit no longer has at the tear
  threshold, so macOS always uses manual follow. Native caption drags of a
  lone-tab window join the same dock tracking; window-scoped AppKit
  observers check the original pointer event, so programmatic moves never arm
  it.
- **Wayland** uses the data-device and toplevel-drag protocols on winit's
  connection. A private per-drag MIME type identifies same-process tabs, so no
  tab data crosses the drag source. Compositors without them keep
  tear-at-release and the window chooser.
- A **lone tab** drags its whole window with dock tracking, without
  recreating the window or its PTYs.

`move_tab_to_new_window` (alias `detach_tab`) does the same move from the
keyboard. `move_tab_to_window` opens a menu of live destinations; selection
revalidates both windows and the source tab's pane ids before docking.

On Wayland, `wayland` shares winit's display but owns its protocol queue, and
its reader wakes the event loop after socket reads. Focus transfer uses
`xdg_activation_v1` with the source window and seat of a recent press;
requests expire after two seconds and revalidate the destination.

External `text/uri-list` drops negotiate Copy only, through bounded pipe
readers with the same list limits as a paste. Delivery rechecks the original
pane, broadcast scope, input generation, modal and lane focus, then uses the
normal quoted, bracketed paste and video-receipt paths.

Kettle sends no cross-process tab handoffs, because they respawn shells
instead of moving live PTYs. The deprecated `--tab-handoff` and
`--tab-handoff-fd` flags remain only to receive one from an older Kettle.

## Session restore

The session records every window's tab and split tree, geometry and each
pane's working directory (the shell's last OSC 7 report, else the OS's read of
the shell process), and writes it atomically to `session.json`. Restore
reopens every window at its saved position, clamped to the current monitors.
`restore-session = auto` follows the platform: on macOS it reads
`NSQuitAlwaysKeepsWindows` (app domain, then global, default keep); Linux
restores; Windows does not. The session is saved only when restore is on, so
a fresh window never clobbers a saved layout.

**One owner.** Only one process restores and writes the default session. The
owner holds `session.owner.lock` beside `session.json` until it exits
(`DefaultSessionClaim`), because the activation lock cannot tell which of
several launches with arguments owns the session. Profile, `--new-process`,
`-e`, `-d`, quick-terminal and `--layout` launches never take it. A launch that
finds it held stays secondary for life: no restore, no write, no cleanup and
no takeover when the owner exits; only a newer build waits for another build's
owner to exit and then takes the lock. `default_session_restoring` gates the load,
every save and content cleanup, so they cannot disagree. A `--config FILE`
launch uses its own `session-<digest>.json`, keyed by a SHA-256 of the file's
canonical path (`launch_session_path`), with the same sibling files and rules.

**When it saves.** Gestures (tab, split and window changes, and every
key-bound action except scrolling) save at the end of dispatch. A sweep, at
most every `SESSION_SWEEP`, catches what no gesture announces: a `cd`, a
divider, a window move, output. A touched session asks for one wake at the end
of the interval and nothing more, so an idle Kettle stays idle. One writer
worker serializes, compares and durably replaces with a single replaceable
pending job and holds no queue lock during filesystem work; quitting saves
once more and waits a bounded time for the write.

**Restore limits.** Before creating any window, renderer or PTY, restore
validates the whole session: bounded window and pane counts and surface sizes,
every rectangle clamped to the current monitors. Restored windows stay hidden
until their first frame, so there is no default-size flash and no partial
restore. A saved directory that no longer exists spawns that pane in `$HOME`
instead of failing the restore. Save writes window 1 into the legacy
top-level fields too, so an older Kettle can still read a new `session.json`.
`resumed_inner` takes only the consumed-once CLI fields; taking the whole
CLI-options struct would silently disable the `--layout`, `--restore` and
`--tab-handoff` loads.

Save Layout reuses the title editor's field and writes a named layout with
strict filename validation, without changing the automatic save destination.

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

## Disposable session content

With restore on, pane text can be saved too. `kettle-core::restore`
snapshots the primary grid, including its history while the alternate screen
is active, as printable text and SGR generated from cells. The raw PTY stream
is never saved, so hyperlinks and other controls cannot enter the snapshot.
Each cell's grapheme mode and DECSCA protection are saved and replayed as
generated controls, and protection is turned off before each row ends, so
nothing the new shell writes is protected. `kettle-ui::session_content`
stores the rows in a versioned sidecar bound to the layout by SHA-256; the
digest stops an old sidecar applying to a changed layout but is not
authentication. It writes version 2 and still reads version 1, whose rows may
lack protection runs. Content stays untrusted and is validated again on load.

A save first builds a `ContentKey` without walking any grid: the layout hash,
the scrollback settings, the window order and each pane's output and geometry
generations. The generations are sampled first, so output racing a snapshot
changes the next key. `ContentThrottle` then writes, keeps the file
(`ContentJob::Keep`, no grid walk) or defers to the next sweep, writing
streaming output at most every 30 seconds. The writer's single pending slot
folds jobs, and a `Keep` never replaces a waiting `Write` or `Remove`.

Both files are written under one hold of `session.json.lock`, so another writer
cannot pair its layout with this content. A failed `session.json` write
changes neither file, and an interrupted pair loses content rather than
applying it to another layout. A stale file or failed save makes the next save
take a fresh snapshot (`UserEvent::SessionResave`), with a cap on consecutive
failures.

With `restore-scrollback-remote = false`, a remote pane saves no rows. When a
pane stops being remote it records the document row just below its screen
(`kettle_core::restore::primary_end_row`, numbered from
`Grid::history_origin`); rows before it stay unsaved while any remain in the
grid.

Restore feeds each terminal its validated content and a divider before its PTY
reader or child starts, so restored rows use the normal grid, search,
selection, accessibility and IME paths. A successful restore removes its
sidecar. Off Windows, `kettle-core::term::seed_restored_content` then arms a
one-shot guard in the vendored engine (`term/restore_clear_guard.rs`) at the
row below the divider. The first ED 2 on the primary screen with the cursor at
home erases only from that row down, so a startup `clear` keeps the restored
rows in view. Any other erase, a primary-screen scroll, the alternate screen,
RIS, DECALN, DECCOLM, the first OSC 133 A prompt mark or user input disarms it,
after which the engine behaves as upstream; ED 3 and focus reports leave it
armed. A resize before any output re-anchors it to the reflowed cursor row. User input reaches it through an
atomic flag set by `Pane::record_user_input` without locking the terminal.
Windows stays unarmed because ConPTY's repaint behaviour has not been checked
against the guard.

## System appearance and reduced motion

Theme schedules never query IP geolocation or OS location services; solar
schedules use configured coordinates. Schedules are evaluated from the current
wall clock, so sleep does not turn them into elapsed-time countdowns.

System appearance is observed apart from a window's rendered palette, and
both appearance and reduced motion feed the normal theme sync and all-window
redraw. macOS observes appearance separately because forcing NSWindow's
appearance to match the palette suppresses winit's appearance events.

On Linux, appearance and reduced motion share one bounded XDG Settings portal
worker (`kettle-ui/src/portal_settings.rs`) that subscribes before reading
snapshots and keeps retries and shutdown off the UI thread. Reduced motion
reads `org.freedesktop.appearance reduced-motion`, then GNOME's
`enable-animations` through the portal (`Preference::resolve`), and with no
portal answer on a GNOME-like session runs the first usable `gsettings` on an
absolute `PATH` entry (`motion/gnome_local.rs`). That local read runs on the
watch's own thread under deadlines and an output cap, kills and reaps an
overrunning child, starts no child after a deadline or stop, and repeats every
30 seconds. Dropping the watch never waits on the filesystem. A pending first
answer holds motion back until the desktop answers or the wait ends; a
desktop that says nothing allows motion.

Every session-bus connection Kettle opens itself (the portal worker, global
shortcuts, notifications, viewer and file-manager hand-offs) goes through
`kettle-ui/src/dbus_bound.rs`, which reads each message's fixed header and
discards a message declaring more than 64 KiB before zbus sizes a buffer for
it. The AccessKit screen-reader connections are opened inside that crate and
are not covered ([AUDIT-DEFERRED.md](../AUDIT-DEFERRED.md)).

## Automatic shell startup and command outcomes

`kettle-ui::shell_integration` extends the core `shell_startup` launch
additions with immutable files verified by `owned_dir`, and loads the bundled
hooks without changing any of the user's startup files. Startup variants are
content-addressed; cleanup keeps every variant used in the last 24 hours plus
a few older ones, because starting shells may still reference them.

- Automatic Bash uses `--posix` and `ENV` (with `--login` for login shells).
  Its startup file turns POSIX mode and `inherit_errexit` off again, restores
  default `HISTFILE` (`~/.bash_history`) and `MAILCHECK` (`60`) unless
  inherited, restores the user's `ENV`, and sources the user's startup files at
  top level, so their declarations keep normal scope. macOS's system Bash 3.2
  ignores this route, so Kettle leaves `/bin/bash` and `/usr/bin/bash` alone
  there.
- Fish removes only Kettle's entry from `XDG_DATA_DIRS`.
- Zsh wrappers accept readable text or compiled `.zwc` startup files.

The core reader keeps known command outcomes apart from prompt navigation,
anchored to primary-grid document rows. `Terminal::jump_to_prompt_row` returns
the target row so a prompt jump can flash an arrival wash (a static tint under
`reduce-motion`) without moving text. `scrollbar::command_tick_rect` places
exit-status ticks on the scrollbar beside a thin gutter bar on visible command
rows. `kettle_render::pane_scrollbar_geometry` gives the scrollbar's column,
thumb and hit strip to rendering, the pointer, AccessKit and control
diagnostics alike, so each sees the bar as painted. None of this changes the
terminal grid, text hit tests or IME layout.
