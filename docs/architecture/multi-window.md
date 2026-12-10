# Multi-window app and window chrome

Part of the [Architecture overview](../ARCHITECTURE.md). The in-process multi-window app, the quick terminal, process exits, and the Linux header bar.

## In-process multi-window

On macOS, `macos-titlebar-style = tabs` creates decorated windows with a
transparent titlebar, hidden native title and full-size content view. AppKit
retains traffic lights, shadow and rounded window mask. The top strip owns the
titlebar pixels, painting the same opaque chrome behind the controls and tabs.
`app::titlebar` queries AppKit's titlebar height and traffic-light frames, with
28 pt and 78 pt fallbacks, scaled to physical pixels. Fullscreen retains the
top band without the traffic-light inset. One tab remains visible and stands
for the title: its body is not a title-bar control, so AppKit drags the
window from it, and a second press within the double-click interval runs
`AppleActionOnDoubleClick` there too. Empty strip space starts a native window
drag; a double-click uses `AppleActionOnDoubleClick`, defaulting to zoom. Tabs
retain their separate reorder/tear-off/re-dock gestures.

`app::chrome::titlebar_tab_layout` lays out the macOS title bar strip, while
`linux_two_row_tab_geometry_in` handles multi-tab GNOME headers. On macOS,
tabs sit centered horizontally around the window midline inside symmetric end
reserves of `left_inset.max(controls_w)` plus a 24 pt drag lane
(`TITLEBAR_DRAG_LANE_SIDE`) on each side. Settings lives in the new-tab menu. When a window
narrows past what symmetric reserves can fit at `tab-min-width`, the right end
fixes to `+ ▾` plus the drag lane and the tab lane uses the full available
middle span; below `tab-min-width`, weighted `scroll-tabbar` overflow keeps
whole tabs at the minimum between `‹` and `›`, and each side drag lane narrows
toward `TITLEBAR_DRAG_LANE_SIDE_FLOOR` (8 pt) before a tab narrows. `titlebar_tab_room`
is the least room the tabs need at the minimum (all of them while they fit, one
between both arrows once they overflow). The window's
`TitlebarStrip` (a `Cell` on `WindowState`, so every `tab_bar` reads and
updates one strip) keeps the first tab shown: the arrows, the wheel and
horizontal swipes scroll it without touching the selection, and a change of
active tab, tab count, slots or strip width since the last layout (a held
one included), or `reveal_active_tab` (Go to Tab, any resize, a scale
change), scrolls just far enough to show the active tab. A close with the pointer records a
`HeldTabs` from the strip as laid out for the press; while the pointer stays
in the band, layouts keep that width and first tab so the next close button
lands under the pointer. Any other tab count or strip width, a new tab, any
other close, a resize, a scale change, scrolling or the pointer leaving ends
the hold, and the layout that lets it go asks for a frame. A window move or
the pointer leaving forgets a title-bar press, so a press after dragging the
window is never taken for a double-click. Plain strips keep
`tab_strip_layout`.

Solid tab/status chrome derives from `theme.background` (24% darker for dark
backgrounds, 6% for light ones); wallpaper modes still resolve through
`chrome-background`. Horizontal inactive separators and rounded hover/pressed
fills derive from strip and foreground with a 1.5:1 floor. Chrome text has
three roles in `chrome::Colors`: primary (`text`, at least 4.5:1), secondary
(`secondary`) and muted (`muted`: the foreground mixed 55% toward the
background, lifted back to 4.5:1). Secondary text moves the foreground toward
the background only until it reaches 7:1 (WCAG AAA), never below 4.5:1 and
never clearer than the foreground itself, so a theme whose own text is under
7:1 shows it undimmed. Inactive top and bottom tab titles, the resting close
glyph on those tabs and enabled menu shortcut, type and check hints are
secondary; a disabled menu row's hint stays muted, and a hovered close glyph
is primary on its chip. When `Overlay::window_focused` is false, tab text and
controls, secondary text included, dim to a 3:1 floor and the active accent
becomes a neutral line; a focused window keeps each role's own floor. The
existing focus-event redraw and retained text-area damage keys repaint both
transitions. The tab close glyph draws at 1.5 times the tab text
(`TAB_CLOSE_GLYPH_SCALE`; `✕` in side bars, `×` elsewhere), and `+`, `▾` and
GNOME's `≡` at 2 times (`TAB_CONTROL_GLYPH_SCALE`).
`tab_strip::control_glyph_metrics` caps each em at 90% of its button's shorter
side and its line at the button's height, so a glyph stays centred and
unclipped; click targets do not change.
`app::chrome::horizontal_new_tab_controls` keeps the plain strip's geometry.
The macOS titlebar instead joins `+` and a 28 pt dropdown with an internal
divider and shared hover fill at the trailing edge of the strip, leaving
Settings, the command palette, Shortcuts, Help, and About directly accessible
in that dropdown (`MenuOrigin::NewTab { compact: false }`).
A tear-off measures its grip into the destination window's centered lone tab
and clamps the grab offset inside that tab.
The menu owns its origin through shell-discovery replacement and submenu
navigation, supplies the accessible name and expanded/pressed state, and
clears with the menu. The AccessKit tab list holds only the tabs; the
strip's own buttons (New tab, the new-tab menu, and in the GNOME
header Find, the main menu and the window buttons) sit beside it in a
`Toolbar` named "Tab bar controls" (`tab_strip_roots`), and each container's
children follow the strip's screen order.
On macOS the dropdown uses the ComboBox role, mapped to AXPopUpButton, and a
toggled value for open state because this adapter drops HasPopup/expanded.
While the menu is open, only its popup remains in the strip's accessibility
tree; pressing it dismisses the menu. Compact-control glyph contrast uses the
same opaque background as the shared hover and open-menu fills.
Titlebar height
is at least 28 pt. These physical rectangles flow through `TabBar` to painting,
clicks, AccessKit and `ui_geometry`; content offsets and IME follow the same
band height. Tooltips use translated action names and the live keymap shortcut,
with shaped natural chrome metrics and window-clamped placement. Shortcut-hint
lanes and shaping both use natural chrome advance, independent of terminal
`cell-width`, including fixed-height macOS titlebar fitting.

`native`, non-top tabs and disabled tabs keep the separate AppKit caption and
content view below it. Borderless windows retain their sharp-alpha fallback.
Config reload synchronizes the native style before laying out the content.
Winit applies blur without frame subviews; Reduce Transparency makes the
window opaque. Native material synchronization preserves the full-size style's
transparent titlebar instead of restoring an opaque AppKit caption.

Windows applies the same raised surface and a contrast-checked text color
through DWM while requesting its system backdrop. Linux probes the live
Wayland registry before enabling Winit's KWin blur path. X11 and Wayland
compositors without that protocol keep the configured opacity without blur,
as Windows does without its backdrop; Kettle's 99% Linux default keeps text
readable until a user lowers it. The live window and an offscreen capture draw
the same scene pass over a transparent clear, so no live-only layer changes
the configured alpha. Settings replaces the Window blur description
with an unavailable note once the probe has answered, and drops the footer's
blur hint on the Window blur and Background opacity rows, in the projection
that paint, hit tests and accessibility share.

The shared tab band supplies painting, pointer hit tests, accessibility, ctl
geometry, IME placement, docking and tear-off placement. Content and status
bands reserve its height once; the traffic-light inset restricts tab and dock
geometry without shifting terminal columns. Tab text fits within the fixed
band even at large terminal font zoom. Title-editor shaping, measurement,
scrolling and pointer slots use the same band scale. Startup initializes this
policy before exact-grid sizing or spawning a pane, using the display scale
until native measurements exist. Recording notices travel separately from
configurable title substitutions and take priority when fitting a label.
The native style retains its previous content origin below AppKit's caption.

The generated application icon uses the historical, font-independent `>_`
mark on every platform. Dark appearance uses a TokyoNight blue system-masked
field, an inset dark face, and a blue mark; light appearance swaps those two
colors exactly. The inset is 24 px in the 256 px macOS rendition and its 24 px
radius follows the system mask instead of competing with it. Icon Composer
owns the adaptive outer mask and lighting. Linux and Windows retain compatible
pre-rounded assets; their live Windows/X11 icon switches with the active theme.
macOS never decodes that icon: an AppKit window has no icon of its own, and
winit's macOS backend drops whatever it is given.
The 16 px raster uses a thicker optical-size version of the same two strokes.
Xcode's asset compiler emits `Assets.car`, the `CFBundleIconName`
metadata, and a loose previous-release `.icns` for the macOS 11 deployment
target. Finder, the closed and running Dock item, and the app switcher therefore
resolve the same adaptive asset.
The native visual result remains a release gate rather than something inferred
from SVG source or a Linux generator test.

Every kettle window lives in one process. `App` holds
`windows: BTreeMap<u64, WindowState>`
(`crates/kettle-ui/src/window_state.rs`) — every per-window field (the
winit window, its renderer, its `Mux` tab/split tree, input + overlay
state) lives in `WindowState`, while `App` keeps the process globals
(config, event-loop proxy, ctl server, Lua VM).

Both window constructors measure the font before creating the window
(`StartupFonts` in `kettle-render`) and size a fresh window through one rule
(`startup_surface` in `app.rs`). An explicit `window-width`/`window-height`
opens at exactly that grid. An unset axis keeps the 160×45 default grid's pixel
size, converted with a baseline cell in **logical** pixels
(`startup_inner_size`) so HiDPI gets the same grid. The cell is 8×16 px at
macOS's 13 px default font and scales with the 14 px default elsewhere
(`startup_geometry_cell`), so the larger font keeps the grid. With neither set,
the default grid is fitted to the
primary monitor, or the largest one on Wayland, at 90 % × 85 %
(`default_startup_inner_size`), so a fresh window on a 1080p monitor clears the
~144 columns agent TUIs want without becoming a screen-wide canvas on an
ultrawide. On a 1366 px wide laptop the fit leaves 154 columns at macOS's
13 px font but 143 at the 14 px default elsewhere, which needs the window
maximized (159 columns). At 1280 logical px, 14 px gives 134 columns fresh
and 149 maximized. The restore
planner's fallback surface for a saved window without geometry is the same rule
in physical pixels. Restored geometry and explicit new-window geometry are
applied after these attributes and still win.

Wayland constructors request the first redraw instead of presenting inline.
Winit paints its decoration subsurfaces before `RedrawRequested`; committing
the main buffer earlier lets the compositor clip those decorations out of the
initial geometry, shrinking the grid at startup and on each tear-off. Other
backends retain their immediate first paint and visibility policy.

The first window's fonts load while the event loop starts. `run_with` starts
the `kettle-font-preload` thread (`font_preload.rs`) before it builds the event
loop. The thread enumerates the system fonts, loads the bundled face and
resolves the text-presentation face (`PreparedFonts` in `kettle-render`), none
of which needs a display. While it waits for the config, it shapes the cell
probe in the compiled-in family, so cosmic-text's matches and faces for it are
loaded; once the config arrives, it does the same for the configured family if
that differs. Bold is not warmed: the first styled cell loads the bundled bold
faces, which clears cosmic-text's match cache. On macOS the thread raises
itself to the user-initiated QoS class: a thread spawned from the main thread
starts at a lower class, and joining it does not raise it. The first window
joins the thread and only measures the cell at the monitor's scale. If the thread could
not start, the first window loads the fonts itself, as every later window does.
A renderer given fonts measured for another scale or size measures them again
(`StartupFonts::remeasure`) instead of enumerating the system fonts a second
time.

Window 1's Vulkan instance is created the same way where Vulkan is its first
GPU attempt: on Linux and FreeBSD (where wgpu has Vulkan), with the default
backend order or `gpu-backend = vulkan`, no GPU pin and an Auto power
preference (`early_vulkan_instance_applies_for`). Once the config and its
command-line overrides are read, `run_with` starts `EarlyGpuInstance` on the
`kettle-gpu-init` thread with the event loop's display handle, the instance
that attempt would create itself. Window 1's renderer joins it inside the
hung-driver watchdog. Only its first Vulkan attempt uses it; every other
attempt, and every later Vulkan attempt, creates its own. If the thread could
not start (or, where panics unwind, panicked), the attempt creates the instance
itself. The thread hands the instance over through a rendezvous, so one nobody
took, such as when startup fails before window 1's renderer, is destroyed by
that thread; its owner waits for that up to two seconds and otherwise leaves the
thread to finish. `gpu-backend = gl`, a pin, macOS and Windows never start it,
so they never load the Vulkan driver early.

On macOS, an eligible first pane starts after `App` construction and before
`run_app`, while AppKit finishes launching. The order is font preload,
event-loop build, application setup, display read and font measurement,
first pane, AppKit launch completion, window, then GPU. A pure `startup_plan`
decides whether the launch may restore and preserves the command/directory
override before spawning consumes it. An override suppresses restoration,
including named-layout writes. Without an override, session restore, layouts
and tab handoffs use the resumed path. Pre-launch also requires Normal or
Hidden state, no configured position, a surface that fits the monitor, and
agreement between the primary NSScreen scale and `mainScreen`'s scale.
Linux keeps the resumed path. Later windows keep their existing construction
path. A rejected monitor fit retains the font system for measurement at the
resumed monitor's scale. Window or renderer creation failures hang up the
children through their owned handles.

PTY output before `run_app` parses into the existing grid. The waker sends
through winit's proxy, which queues the wake until after `Resumed`; the bounded
terminal event queue and existing recorder backpressure still apply. The
pre-launch pane supplies the window's exact surface and measured fonts.
`resumed_inner` skips its session load, font measurement and spawn, compares
the startup monitor, and warns if it changed. `display_read`, `path=pre_launch`,
optional `monitor_match`, and `fonts_wait_ms` extend the startup diagnostics.

A separate opt-in `kettle::pty_geometry=info` diagnostic observes the first
Unix PTY immediately after creation, before child spawn or any correction.
The recording clock starts before openpty; the creation timestamp and initial
read follow openpty before command setup. It retains at most 64 resize attempts, including no-ops and failures, and
reads final native geometry after a three-second recording deadline. The UI
merges that deadline into its existing wait schedule, including for hidden
windows; it starts no observer thread. Early teardown emits an incomplete
record. One provisional `native_pty_v1` JSON line after `native_pty=` contains
version, clock, process/pane
linkage, timestamps, geometries, fixed outcomes/reasons and numeric errors.
It contains no command, directory, environment, title or terminal data.
The harness joins decimal-string application PID and focused pane ID, then
checks the wrapper session ID against the native child PID. The child
observation belongs to the harness. A no-call no-op has signal_sent=false; a
native call has unknown signal delivery. Strict startup checks join this data and
verify coverage through its two-second interval; complete recording alone
is not evidence of correct geometry. This diagnostic remains off in ordinary
launches and performance measurements until observer cost is checked.

Startup marks its phases in `startup_trace` (`kettle-ui`): `main`, `run_with`,
the built event loop, the loaded config, the built `App`, the font thread's
enumerated and ready fonts, `Resumed`, the start and end of the first window's
wait for the font thread and cell measurement, including its own full font load
without a thread, the first pane's spawn, the created window, the ready GPU,
the reveal and the first frame.
The two font-thread phases print `thread=fonts`. Each mark is one atomic
store of the raw monotonic clock, the first time only: `CLOCK_UPTIME_RAW` on
macOS, the clock the macOS standing harness uses, and `CLOCK_MONOTONIC` on
Linux. The first frame is the first one the window startup created presents,
not one that timed out or found the window occluded, and not a restored
secondary window's. The stamps print once, in the order they happened, under
the `kettle::startup` log target, so `RUST_LOG=warn,kettle::startup=info` shows
them without turning on anything else. They print at that first frame; a window
that starts hidden prints them at the end of its startup, without a first
frame, and a startup that exits before any frame prints how far it got.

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
per-user runtime/state directory. One advisory lock elects a primary. The
endpoint accepts versioned `open_window`, `focus_or_open`, and
`toggle_quick_terminal` requests capped at 8 KiB. A quick-terminal toggle
may carry a Wayland activation token of up to 4,096 bytes. The endpoint
verifies same-user peers, while the connecting secondary authenticates the
primary before sending its launch identity. Accepted clients run in independent
workers (at most 16), and every frame read/write has a five-second deadline, so
one incomplete or unread connection cannot serialize later launches. A
capacity-32 handoff reaches the winit thread, and
the secondary exits only after that thread confirms OS-window creation. Because
the window opens before the response is written, delivery is at-least-once and
every request carries a per-launch idempotency key: the primary remembers what
it did for that key (bounded, expiring) and answers a retry from the record, so
a response lost to a slow cold start cannot open a second window for one click.
A retry that arrives while the first attempt is still in the handler waits for
its outcome instead of racing it. The wait is shorter than one frame deadline,
because the requester's read deadline started earlier and an answer after that
deadline would be written to nobody. A busy,
incompatible, timed-out, or failed request falls back to a separate process so
a launcher click is never discarded. User-supplied arguments bypass activation;
`--new-process` provides a discoverable isolation escape hatch for an otherwise
default launch. Dev-record builds also compare a bounded path fingerprint and
raw-input policy before joining, preventing recording-policy drift without
putting a user path on the wire.

Each build, named by its source hash, elects its own primary under its own lock
and endpoint, so after an update the first launch of the new build becomes its
primary while the old one keeps its windows. A new primary removes the
activation files of builds whose lock is free, and while another build's
primary is alive it leaves shared per-user state to it: the restorable session,
pending remote commands, and older agent files.

On macOS, the delegate's reopen event reads the captured bundle's current
version off the UI thread. NSWorkspace creates a new instance of the newer
on-disk bundle without substituting a running app. Its internal
`--reopen` request uses the same election, identity and idempotency rules, but
focuses an existing window before opening one. A single in-flight lookup or
launch coalesces repeated Dock events. Old windows and PTYs remain alive.

- **Take-out/put-back dispatch** — the `ApplicationHandler` entry points
  remove the addressed window from the map, run the inner handlers with
  disjoint `&mut App` + `&mut WindowState` borrows, then reinsert it.
  Window closes route through a single funnel
  (`pending_window_closes: BTreeSet<window id>` →
  `finish_window_dispatch`). A request can be consumed only by the window id
  that produced it, including when ctl dispatch temporarily checks out a
  mapped sibling. The funnel exits the event loop only when no windows remain.
- **One GPU context** — the wgpu `GpuContext { instance, adapter,
  device, queue }` is created with window 1 and shared; each subsequent
  window gets its own surface via `Renderer::new_with_gpu` (synchronous —
  no adapter request, no watchdog needed). Live windows, `--gpu-info`,
  screenshots, offscreen tests, detection, and recovery share one adapter
  policy. A config-pinned GPU (`gpu-vendor-id` /
  `-device-id` / `-name`, set via Settings → Graphics) wins; `gpu-backend`
  applies with or without that physical pin. Auto backend order is deterministic
  (DX12 first on Windows, Metal on macOS, Vulkan elsewhere), and unavailable
  explicit backends log an observable fallback to native order. The common
  unpinned Auto path enables and probes one backend at a time, so successful
  Windows DX12 startup does not initialize the Vulkan ICD. Pins and explicit
  low/high preference use one cross-backend enumeration; low/high ranks the
  physical GPU before backend and preserves the platform-preferred adapter for
  equal-class ties. Live instances retain winit's event-loop-owned
  `OwnedDisplayHandle` so the GLES fallback can present under Wayland without
  keeping window 1 alive. An absent pin
  (eGPU unplugged, driver swap) falls through to the power policy, so a stale
  portable config never prevents startup. Because the device/surface graph
  can't hot-swap and every window shares the one adapter, GPU changes apply on
  the next launch (the settings panel shows a "restart to apply" hint).
  Device creation retains the adapter's full 2D texture dimension for large
  high-DPI surfaces but clamps every other WebGPU default to the adapter's
  advertised limit. That common policy covers live windows, screenshots,
  offscreen checks, and renderer tests. It permits graphics-only virtual GLES
  adapters that advertise zero compute workgroups without inflating Kettle's
  resource envelope to every hardware maximum; Kettle has no compute pipeline.
  Every instance leaves out wgpu's `VALIDATION_INDIRECT_CALL`, so no device
  builds its two indirect-argument validation compute pipelines; Kettle issues
  no indirect draw or dispatch, and
  `crates/kettle-test-support/tests/gpu_indirect_calls.rs` fails if one
  appears. A renderer that creates its device (window 1, the first renderer a
  GPU recovery rebuilds on a new device, and test-only headless renderers)
  compiles the outline, first rounded-surface,
  presentation, starfield and glyph pipelines on worker threads with clones of
  that device while it builds the text renderers and shared pipelines, and
  joins each where it used to build it. The glyph pipeline only compiles
  there: its budgeted atlases and buffers are still made after the image
  layers, so the graphics budget is charged in the same order. Their errors
  reach the device's uncaptured-error handler. A renderer built on an
  existing device (windows 2..N, recovery's surface repairs and its other
  windows) builds every pipeline on the calling thread as before, since
  wgpu's error scopes are per thread and a caller may hold one; so does GL,
  whose device calls all wait on one context lock.
  A fatal wgpu error latches one bounded in-memory `GpuFault`; the event loop
  then rebuilds every renderer on a pure settle/backoff state machine
  (same physical GPU through an alternate backend → surface-preferred GPU →
  another physical hardware GPU → software) without dropping PTYs.
  Driver callbacks never perform filesystem I/O. The event-loop thread writes
  capped, rotated, terminal-content-free JSONL incident records under the
  per-user cache. Surface acquisition treats both `Success` and `Suboptimal`
  outcomes as renderable; a suboptimal frame is submitted and presented before
  the surface is reconfigured for the next acquisition. Rendering is a UI
  transaction: `Renderer::render_frame*` returns `Presented`, `RetryLater`,
  `Occluded`, or `SurfaceLost`, and the normal `kettle-ui` render path commits
  output-generation counters, the paint timestamp, and flood-pacing state only
  for `Presented`. Candidate output-generation maps are recycled and swapped on
  commit, so this correctness boundary adds no steady-state per-frame
  allocation. Visible startup windows are a lifecycle exception: they are
  revealed immediately after renderer initialization, before the first redraw.
  Genuine device loss is the other deliberate exception: the redraw guard
  snapshots output generations without presentation so a streaming PTY cannot
  spin while the GPU renderers are being recovered. Paint scheduling uses the
  same occluded/minimized/explicitly-invisible predicate as animation and retry
  scheduling, retains terminal damage while hidden, and repaints on restore.
  Transport wakeups are a separate concern: an opt-in recorder or Lua output
  sidechannel keeps them enabled so its bounded queue can drain, but those
  event-loop wakes do not authorize a hidden-window paint.
  Device loss stops and rebuilds only the windows on the GPU: a CPU window
  beside them, kept after another window's presenter fell back to the shared
  device, keeps presenting through the loss and any failed rebuild, and a lost
  device that no window draws on is dropped, leaving the process CPU-only.
  Before releasing a failed device, every GPU window retains a CPU-only
  recovery snapshot of its live font family/size, cell scaling, and any queued
  screenshot completion. The snapshot survives failed adapter escalations; an
  all-or-nothing successful rebuild reapplies it at the window's current
  monitor scale and size, invalidates stale pane snapshots, and reflows every
  nonzero surface exactly once. The window accent is not in the snapshot: the
  App's accent claim is its only source, can change while a window has no
  renderer, and is applied to every replacement renderer.
  Timeout and `Outdated` retain damage and enter a capped, deadline-driven
  per-window retry. Hidden, minimized, or compositor-occluded windows leave that
  repair armed without a wake deadline. wgpu 30 `Lost` recreates the affected
  surface/renderer through `Instance::create_surface` while keeping the healthy
  shared device; only the device-lost callback, out-of-memory, or internal GPU
  errors enter process-wide adapter/device recovery. Other render errors rebuild
  the affected renderer's retained resources on their own capped backoff.
- **Presentation and readback respect the window-system boundary** — every live
  frame calls winit's `pre_present_notify` after queue submission and
  immediately before `present`, which is required for correct compositor frame
  tracking. A live screenshot renders one scene into a process-budgeted,
  transient offscreen target before swapchain acquisition, copies that texture
  in the same submission when a drawable exists (or in its own submission when
  it does not), then hands the staging buffer to one bounded worker for finite
  GPU waits (at most two, each bounded to five seconds), mapping, and conversion.
  Each screenshot target and padded readback allocation is capped at 256 MiB.
  The target, staging buffer, and their separate process-budget reservations are admitted
  before encoding and travel with that job until submission completion or
  device loss; one wait timeout retains rather than undercounts them, while two
  consecutive timeouts classify the shared device as wedged and enter ordinary
  device recovery. Once readback reaches bounded CPU memory, those GPU objects
  and reservations drop immediately; crop, PNG encoding, inode sync, and atomic
  publication run in one process-wide fixed two-worker persistence pool shared
  by every window and replacement renderer. Thus one cancelled
  save stuck in the filesystem cannot retain capture admission indefinitely,
  while the pool bounds stranded CPU buffers. This makes
  capture independent of Metal occlusion and surface `COPY_SRC` without
  weakening the retained terminal-image limit. The event-loop thread never
  waits for a GPU readback; targets known hidden/minimized fail promptly, while
  a backend that cannot report those states falls back to the bounded control
  timeout. Encoding and the staged-inode durability flush remain cancellable;
  cancellation and publication use one atomic final transition immediately
  before the no-replace link/rename, so the destination is never a partial
  file. A finite post-commit grace period reports an uncertain destination
  instead of blocking a control thread indefinitely if publication itself
  stalls. Publication errors distinguish "not published" from
  "destination may exist" after durability, verification, or staging-cleanup
  failure. A wedged worker explicitly wakes the event loop after destroying the
  device, and genuine wgpu loss callbacks use the same process-wide wake, so an
  occluded application enters recovery. A concurrent GPU capture receives an
  explicit busy result; persistence accepts at most two jobs.
- **Runtime diagnostics are phase-only** — a watchdog observes fixed event-loop
  phase names (`resumed`, `gpu_init`, `window_event`, `redraw`, `user_event`,
  `about_to_wait`) and writes one private, rotated record after a bounded stall.
  An event-loop backend error writes the same record shape on exit. Records
  include only version, pid, display backend, phase, elapsed time, window count,
  and a sanitized bounded error; terminal bytes, commands, environment values,
  and paths never cross this boundary. The logging subscriber bridges both
  `log` and `tracing`, preserving winit's Wayland protocol error in stderr and
  the journal.
- **PTY wakeups fan out** to all windows, gated per window by a per-pane
  output-generation counter — plain output emits no `TermEvent`, so the
  counter is the only reliable "this pane has new bytes" signal. The reader
  publishes that counter with release ordering before requesting its per-pane
  gate for text, images, animation, progress, and notification side channels;
  parser callbacks never bypass this ordered path.
- **Filesystem notifications are hints, not commands** — the config and legacy
  remote-command watchers observe a containing directory so atomic replacement
  remains portable, then require the exact target path and a create, modify, or
  remove event. Non-mutating access events are rejected: on Linux, reading a
  watched file can itself emit `Access(Open)`, so treating access as a change
  creates a reload feedback loop. Each watcher also has a one-in-flight atomic
  latch. Config changes settle for 75 ms through winit's `WaitUntil` control
  flow, with no event-thread sleep, then load and compile process-wide state
  once before applying renderer changes to every window. The latch re-arms
  immediately before the read so a racing genuine edit is not lost. Remote
  commands share an advisory lock between sender append and receiver claim.
  Processes watching the same spool compete for batches: the first claimant
  receives each batch, regardless of launch order. Use a distinct
  `--remote-file` path for each receiving process and its senders to target it.
  Current `--remote-send` writers encode each exact argument as one
  `send-text-json <JSON_STRING>` line, preserving literal backslash escapes,
  LF, CR, NUL, and command-looking text without allowing payload lines to
  become operations. The receiver accepts the older lossy `send-text` form for
  direct-writer compatibility; malformed JSON contributes only to the
  coalesced unknown-line count, and diagnostics never include payload content.
  The spool is capped at 1 MiB and a claimed batch at 1,024 operations; an
  over-limit batch is rejected before any retained prefix is dispatched, and
  unknown-line diagnostics are coalesced. A busy lock or backpressured pane
  arms an event-loop deadline rather than sleeping. A claim reads and
  truncates one batch under the lock, then dispatches its parsed commands from
  an ordered in-memory FIFO before claiming another batch. This makes notification
  coalescing safe but the legacy file transport deliberately **at-most-once**:
  process failure after claim can lose the claimed suffix. `kettle ctl` is the
  acknowledged alternative and returns only after enqueue success or a typed
  input error.
- **Pane ids are process-global** (the `NEXT_PANE_ID` atomic), so the
  agent control plane and the session file address panes unambiguously
  across windows.
- **Per-window accents (Peacock), on by default** — `accent-color =
  auto` (the default) gives each new window a theme-pool hue that no live
  window holds, while one remains. A theme switch, or a palette edit that keeps
  the theme name, keeps every window's pool slot and maps it onto the new pool,
  so windows shift together; a smaller pool can map two slots to one hue until
  a window is reopened. Each window records the pool's eight input colors, a
  fixed array compared every frame without allocating, and a tab leaving a
  window brings the source's accent up to date before the torn window avoids
  it.
  Process-local claims are authoritative: each
  `WindowAccent` owns a live color handle, and `App` keeps weak references
  to those handles. A checked-out window retains its reservation; closing
  it or switching to a pinned accent releases it. Allocation prunes expired
  handles and theme changes update the live color. The pool has at most eight
  entries, so selection takes linear time in the tracked claim slots and
  external entries. The claim vector reuses its peak capacity; temporary
  selection storage is linear in the surviving claims and external entries.
  A full pool reuses the least-used hue, with the project's seed breaking ties.
  A torn window excludes its opener's actual RGB when the pool has another
  distinct color, even at saturation. The source color travels with the live
  tab and is claimed before the new window is revealed or first painted.
  Best-effort
  cross-process dedupe goes through a presence registry in kettle-ctl
  (`crates/kettle-ctl/src/presence.rs`: one `<pid>-w<seq>.json` per
  window under `<runtime base>/kettle/instances`, a sibling of the ctl
  discovery dir; RAII guard, dead-owner pruning, best-effort). The directory and
  leaves are current-user private on Unix; reads are no-follow and capped at
  4 KiB, and version, filename identity, PID, owner start-time token, and
  `#rrggbb` fields are validated before a claim participates in color
  selection.
  Creation, color updates, and removal use one presence writer with at most
  1,024 admitted claims and one pending color per claim. Preview updates replace
  pending colors without waiting for disk; local ownership and renderer changes
  stay synchronous. Closing cancels pending colors; reopening the same filename
  reuses its slot so an old removal cannot erase the replacement claim.
  Admission or worker-start failure keeps local ownership working without a
  cross-process claim.
  `accent-color = theme|off|none` opts out; a hex value pins one color.

On macOS, window-scoped AppKit observers retain the last logical client rectangle across
fullscreen. A generation-tagged event restores it after the native delegate
finishes, converting through the restored style so a temporary caption adds no
height. Observers are removed
before their window drops; fullscreen startup leaves AppKit's first restore alone.

## Quick terminal

`kettle-ui::quick_terminal` owns a pure visibility/focus-return model and screen
geometry. `App` owns one optional quick-window sequence alongside its regular
windows, so hiding preserves the same Mux and PTYs. The event-loop integration
reuses window construction, renderer initialization, focus reports and frame
scheduling. A 150 ms slide in on show and out on hide uses the shared system
motion preference; no worker mutates window geometry. The slide out is the
slide in played backwards, so a toggle mid-slide turns it around where the
window is. Slides start at the toggle: on macOS a window wholly off the screen
is occluded and presents no frame, so a new window cannot paint until the
slide brings it on screen. A slide out hides the window once it is off the
screen, then parks it on its frame for a show that does not slide. The quick workspace is excluded from normal saved
sessions. The cold-launch quick-window identity is assigned when App is built,
before Lua startup actions or session snapshots. Existing window activation
paths update the same visibility/focus-return model. macOS screen selection,
placement and animation use logical AppKit points, moving before resizing so
mixed screen scales cannot reinterpret destination dimensions. AppKit keeps a
floating window's top below the menu bar, so the target's top is the visible
frame's, and a top slide starts wholly above the screen at the pop-up menu
level, returning to the floating level once it settles or hides.

`kettle quick-terminal` uses `kettle-ctl` activation with a validated
`toggle_quick_terminal` action and the existing per-launch idempotency key,
private endpoint, bounded queue and confirmation timeout. A lost reply cannot
toggle twice. A bounded desktop-issued Wayland activation token travels only
with a quick toggle and is consumed through the existing Wayland bridge; it is
never logged. An expired or absent token cannot bypass compositor focus policy.
A new primary starts directly in its quick window. Native hotkey
registrations are scoped resources: Carbon handlers on the macOS main thread,
and an X11 connection whose passive grabs end when the registration drops.
Settings capture reads physical modifiers, including composing Option, and
canonicalizes shifted US punctuation to base keys plus Shift before persistence
and native registration.
Native callbacks only enqueue an event-loop toggle. On Wayland, a dedicated
`kettle-shortcuts` thread drives async zbus, with Registry registration before
other portal calls. A trusted app-wide file lock arbitrates across build primaries;
waiters poll for takeover. A portable model gates repeats until Deactivated and
resets on session/connection loss. Commands coalesce through shared desired state,
while bounded, generation-tagged activations carry tokens outside Debug events.
The window-less event drain consumes tokens through the existing Wayland bridge
and republishes Settings/accessibility. Request signals are subscribed before
calls, with bounded bodies and sender/session/request validation. Bind outcomes
persist a private, bounded, desktop/chord-scoped prompt suppression record;
response 2 is deliberately treated as ambiguous. Configuration only loses its v2
action on an unsupported-method error. A nonempty preference change keeps the
existing session or pending dialog. Desktop-owned trigger text is bounded and
sanitized; absence means unknown, not unbound. Wayland size ignores Position and
skips Kettle's slide. Tokenless activation is best effort under compositor policy.
Windows and unsupported Wayland desktops retain the CLI desktop-shortcut fallback.


Link hover and hint chrome use `kettle-render::PaneStatus` projections from the
focused terminal rectangle. `link_status_layout` shares destination elision and
avoidance bounds across painting, AccessKit and `ui_geometry`: the hovered
link's cells, then the row holding the visible text cursor
(`Terminal::visible_cursor_row`). When the bottom edge or the usual placement
would cover that row, the top edge is tried first (top left, top right, then
just below the link). Only if all three are blocked does the usual placement
apply, and it can cover that row.
Hint chips share `hint_label_rect`. The legend wraps and moves clear of bottom-row chips when
space permits. Quick select with nothing to label shows "No hints here" in
the legend's place for three seconds (`NoHintsNotice`, `no_hints_status`),
which the scheduler expires and which a screen reader hears as a polite
status. All are passive overlays, so they reserve no terminal cells and
do not change pointer grid mapping or terminal IME placement. A hover records
`LinksScanKey` at native pointer movement and becomes invalid on viewport or
focus changes. Typing, wheel input, pointer exit and focus events explicitly
dismiss it. Modifier presses preserve it so the advertised opening gesture
remains visible. A selection drag suspends hover in `link_under_native_pointer`,
and `link_rects` clears the hover flag of a link group any of whose cells is
selected, leaving its status and hand cursor. The hand also needs
`link_click_opens`, the test the press makes (`link-single-click`, or Ctrl or
Cmd held), so a plain hover keeps the I-beam and a modifier change re-syncs the
cursor. Hint actions and their legend share `hint_action`; OSC 8
captions use the URI rather than their displayed text. The underlines
themselves are pane quads: `terminal::link_decoration` picks each line from
the link's hover state, its source and `link-underline`, and pane quads are
rebuilt every frame, so a reloaded mode repaints without a cache key.

## Process exits and persistent chrome notices

The UI applies exit policy only after ordered PTY EOF or the existing bounded
Windows drain. A successful direct-child status closes `close-on-success`
panes; failures and `hold` panes retain their grids and release the child handle.
A late status is polled on the existing bounded held-child cadence.
`ProcessLaunch` retains a clone of the actual spawn command builder in memory,
including cwd, invocation name and environment. Held-pane restart replays it
with the same pane ID and split placement; failed spawn preserves the old pane.
The snapshot is never serialized or logged.

Persistent exit banners and config diagnostics reuse the update-toast painter.
Their overlay rectangles are projected once for paint, pointer hit testing,
AccessKit and `ctl ui_geometry`; they do not reserve terminal rows or move IME
coordinates. Config diagnostics retain tokenizer source lines and raw key names,
exclude values, and cap the notice at three entries plus a remaining count.
Tab accessibility uses the renderer's `TabBar` segments and control rectangles
on either axis, with pane anchors to reject stale actions after tabs close.

## Linux Wayland header bar

`linux-titlebar-style = tabs` draws a native-looking libadwaita header bar when
Wayland negotiates client decorations. With one tab, no title edit, `tab-bar`
not `always`, and the bar at the top, `lone_header_title` keeps a single 46
logical pixel row (`TabBar::lone_title = true`, `header_height = 0.0`): `+` and
Find/`≡`/window controls flank the window title in bundled Fira Sans Bold
(`header_title`), and any dock preview paints its tab and insertion marker inside
that existing 46 logical pixel header without resizing panes. When multiple tabs
are open, or with `tab-bar = always` or an inline tab-title edit,
`linux_two_row_tabs` switches to an 82 logical pixel two-row header
(`header_height = 46 * scale` for the `AdwHeaderBar` row plus
`LINUX_TAB_ROW_HEIGHT = 36 * scale` for `AdwTabBar`):
the `AdwHeaderBar` row plus `LINUX_TAB_ROW_HEIGHT = 36 * scale` for `AdwTabBar`):
Row 1 keeps `+`, Find, `≡`, `window_controls`, and the window-centered active
tab title in `TabBar::header_title_rect` (`prepare_header_title_in`), while Row 2
lays out tabs across the full `0..width` span via `linux_two_row_tab_geometry_in`
so an even number of tabs aligns directly with equal pane splits regardless of
left/right/split window-button placement. `linux_title_space` restricts header
drag/double-click/menu handling to Row 1 (`y < tab_row_y()`), and `header_hairline_rects`
draws both the Row 1–Row 2 divider hairline and the bottom strip hairline.
The shared `WindowState::macos_titlebar_tabs` flag retains its historical name;
`linux_titlebar` identifies windows that also need Kettle window controls.
For the lone title, the painter skips the tab surface, accent line and hover
fill and resolves the title against the header (`tab_strip::tab_paint_state`);
the strip drops the close button and hint, and `linux_title_space` routes
presses on the title like empty header space. The header title is shaped in
Fira Sans Bold, registered under a family of its own so no installed font
matches it, at GNOME's 11 pt, centred on the header and fitted to its lane by
measured width with the tab strip's own shortenings; only Linux builds embed the
face. `+`, Find and the main menu are GNOME's `tab-new`, `edit-find` and
`open-menu` symbolic icons, rasterized as coverage masks (`header_icons`) in
34-point flat buttons, 7 points from the lane's ends and 6 apart, as
libadwaita lays out a header.
Find (`TabBar::search`) toggles the search bar through `toggle_header_find`
from a press, ctl or AccessKit, shows toggled while Find is open and gives way
first in a narrow Row 1 title lane. `header_hairline_rects` draws one-point
lines, 1.5:1 against the header and the terminal, along the header's bottom
edges. In the two-row GNOME header and in the macOS title bar strip
(`tab_strip::inset_pill_tabs`) the active and hovered tabs paint as pills inset
from Row 2 / the band's top and bottom and 3 points from the tab's sides
(`tab_pill_rect`), all four corners rounded, with the active accent a 2-point
bar inside the pill (`tab_pill_accent_rect`); the hit rects still span the row,
and the hairline runs unbroken under the pills, painted after the strip's
buttons (`HorizontalTabQuads::separator`). Other strips keep band-high tabs.
`TabBar::header_height`, `TabBar::header_title_rect`, and `TabBar::window_controls`
carry physical coordinates to painting, pointer routing, AccessKit, and `kettle ctl ui_geometry`.
carries the same physical rectangles, localized names and hover/press state
to painting, pointer routing, AccessKit and
`kettle ctl ui_geometry`. Terminal layout, status/search bands, title editing
and IME candidate positioning continue to use the shared content area. Startup
size correction adds the header before renderer creation, preserving explicit
grid dimensions. The strip uses `resolve_chrome_bg`. Window controls follow
libadwaita: 34-point targets 3 points apart, the outermost 7 points from the
header's end (`window_buttons::ButtonLayout::reservations`), each a 24-point
disc of the header's foreground (10 % at rest, 15 % hovered, 30 % pressed,
floored at 1.15:1, 1.4:1 and 2:1) under its symbolic glyph, 1.5 to 2 points
wide. Glyphs and the title retain 4.5:1 contrast when focused and 3:1 when an
unfocused window fades the header; tab titles keep 4.5:1 when dimmed, since
they still name the tabs, and horizontal tab bars keep resting titles centered while showing configured go-to-tab shortcuts in hover tooltips and fading in keycap peek badges (`0`–`255 ms`) on modifier hold.
Outer corners remain square.

Stock winit cannot report whether the compositor granted server-side
decorations, so Kettle decides by desktop: on Wayland, when `XDG_CURRENT_DESKTOP`
names GNOME or another Mutter-based desktop (which offer no server frame), the
window is created without decorations and Kettle draws the header; elsewhere
winit keeps negotiating the compositor's frame, and X11 keeps the window
manager's. Once the window exists, its display handle confirms Wayland, and
reloads keep `is_decorated()` equal to "Kettle does not own the header". Without
a tiled-state query, maximized and fullscreen windows drop the resize band. No
text renderer or font dependency is added; the title face is a bundled asset.

Primary presses on empty space or a lone title call `drag_window`; a second
nearby press within 400 ms toggles maximize. Secondary presses call `show_window_menu`; middle
presses are consumed. The 6 logical pixel inner resize band takes priority over
header input and uses `drag_resize_window`, except when maximized, fullscreen
or non-resizable. Tiled windows retain the band because tiled state is not
available. Native window controls activate on release over
the originally pressed control, and so do `+` and Find
(`press_strip_button` / `release_strip_button`; `release_settings_gear` stays
wired if a strip configures a gear): each
shows pressed while the pointer stays on it, and a release anywhere else
cancels. A tab's close works the same way (`press_tab_close` /
`release_tab_close`, sharing `tab_close_target`): the primary button on its
`✕`, or the middle button anywhere on the tab, arms the close with the tab's
panes, and only a release where that press would close the same tab closes
it, through `close_tab_with_pointer` and its `ask-before-closing` question.
A press on a `✕` therefore never starts a tab drag. A second primary press
on a tab's body within `CHROME_DOUBLE_CLICK` and a few pixels of the first
(`double_click_tab`) opens `EditTabTitle` instead of arming the drag.
A modal that takes the pointer while any of these is held ends its press
(`WindowState::cancel_button_presses`), so the release does nothing even after
the modal has closed, and so does the next primary press, native or ctl, so a
press whose release never came cannot take a later click's release. Notice
and toast buttons, including the actionable notification body, arm on primary
press in native input and `ctl`. Release activates only over the same unchanged
target. Moving off it, a layout change, a modal opening, focus loss, or leaving
the window cancels the press. The `▾` (GNOME's `≡`) is a menu button and opens
on press, as GTK's and AppKit's do. The overflow arrows step on press. Close
follows the native `CloseRequested` confirmation policy. AccessKit exposes
the same actions. Synthetic control input can activate buttons but does not
impersonate a compositor drag serial.
The shared `portal_settings.rs` watcher also reads GNOME button-layout beside
reduced-motion and color-scheme, with bounded parsing and live updates.
Left/right lanes, order and omissions
share the control geometry. Missing or invalid settings use the default right
minimize, maximize/restore, close order.

Profile switching reads a bounded config snapshot before changing the active
path or trust mode. A missing or refused cached target leaves the active profile
in place. The reload consumes that same path-bound snapshot, so deletion after
the read cannot replace it with defaults. This preserves the existing config
reload work; profile directory enumeration runs on the inventory worker.
Inventory refresh preserves a manually scrolled menu viewport, independently of
its highlighted row. Resize and keyboard navigation still keep selection visible.
