# Threading model

Part of the [Architecture overview](../ARCHITECTURE.md). Which thread owns
what, and the invariants that keep the UI thread from blocking.

```mermaid
flowchart LR
    accTitle: Kettle's threads
    accDescr: The main thread owns every window, input, and all GPU work, each pane adds a pump, a parser, and an input worker, and slow system calls run on bounded workers.
    pty["PTY"] --> pump
    subgraph pane["Each pane"]
        pump["PTY pump"] -->|"bounded buffers"| parser["Parser thread"]
        input["Input worker"]
    end
    parser -->|"under a Mutex"| grid[("Terminal grid")]
    parser -->|"at most one wake"| main["Main thread<br/>winit loop, windows, input,<br/>all GPU work, Lua"]
    main -->|"snapshot"| grid
    main -->|"keys and pastes"| input
    input --> pty
    main -->|"64-message queue"| notify["Desktop-notification worker"]
    main -->|"up to 4 at once"| launch["System launchers"]
    main -->|"one-slot request"| profiles["Profile-inventory worker"]
```

## Main thread

The main thread runs the winit event loop, all GPU work, every window's tab
and split tree (the `windows` map, see
[In-process multi-window](multi-window.md#in-process-multi-window)), input
encoding, overlays, session save and restore, and the cursor-blink and bell
timers. It schedules a wake with `ControlFlow::WaitUntil` only while something
animates, so an idle terminal does no work. It never waits on a worker: every
slow or blocking call below runs elsewhere with a bounded handoff.

Two resize rules keep the main thread's view and the PTY consistent:

- **A monitor-DPI change is one layout transaction per window.** On Windows,
  winit delivers `ScaleFactorChanged` before the physical `Resized`. The
  renderer adopts the new glyph scale in the first event, and a per-window
  coalescer defers surface, grid, recorder and PTY resizes until the physical
  size arrives (or `about_to_wait` commits the live size if none does). So a
  window crossing monitors never sends an intermediate grid or a duplicate
  `SIGWINCH`.
- **PTY geometry is one versioned grid-and-pixel transaction.** Each restored
  or newly split pane gets its exact size before its child spawns. Reaping a
  pane marks a resize for the sibling that takes its space; otherwise the
  survivor would be painted larger while its PTY keeps the old size. Reflow,
  image-cell conversion and the published pixel size take the `Term` lock, then
  the geometry lock, so two resize generations never mix. Desired geometry is
  tracked apart from the last native size that succeeded, so a failed resize is
  retried on the next layout pass. Windows clamps ConPTY sizes to signed 16-bit
  and skips `ResizePseudoConsole` when only the pixel size changed.

## Per-pane threads

Each pane has one blocking pump thread, one parser thread and one input
worker. The pump reads the PTY into a bounded channel of recycled buffers. The
parser runs `Extractor::feed`, records image and metadata chunks, drives text
into the `alacritty_terminal::Term` (behind a `Mutex` shared with the
renderer) and wakes the UI. Splitting the read from the parse keeps parser
deadlines without unbounded buffering. [Terminal core](terminal-core.md)
covers the data flow; the input worker's lanes are under
[Input worker](terminal-core.md#input-worker).

**Teardown never joins.** `Terminal::Drop` (`crates/kettle-core/src/term.rs`)
runs on the UI thread when a pane closes, so it must never `join()` its
workers. On Windows a ConPTY `read()` unblocks only once the pseudoconsole is
closed, and before Windows 11 24H2
[`ClosePseudoConsole`](https://learn.microsoft.com/en-us/windows/console/closepseudoconsole)
can wait forever unless its output is drained. So Drop:

1. switches the pump to discard mode, with a handoff that bypasses a full
   parser queue, so draining never depends on parser or UI progress;
2. moves child kill, reap and master close to a detached teardown worker, which
   sets the reader's stop flag only after the close returns;
3. detaches the parser thread.

The workers own only moved values or `Arc` clones and exit on their own. Unix
checks the cached child status before signalling, so it never signals a reaped
PID. If the teardown thread cannot start, Kettle logs, stops the reader and
leaks the native handles rather than block the UI thread on a platform close.

## Output wakes and paint pacing

A per-pane atomic wake gate lets a renderable pane publish at most one pending
event-loop wake, however fast output arrives. Hidden, minimized, occluded or
renderer-less panes keep their damage without a redraw deadline and publish one
wake when they become renderable again. A pane with a recorder or Lua output
hook keeps transport wakes while hidden so that bounded queue drains, but those
wakes never reach presentation.

The per-window paint pacer moves `deferred → queued → presenting → idle` only
after a presented frame; a failed presentation returns to `deferred` without a
busy deadline. The pane's wake latch stays closed through a deferred interval
and reopens when a real frame is about to snapshot generations, with one
exception: a settled typed echo reopens its panes' latches when it arms. A
queued wake already covered by a presented frame is acknowledged and then
resampled, which closes the race between the stale check and the rearm.
Visibility, recovery, reap and renderer guards run before the pacer can enter
`presenting`, so an early return cannot strand it or start a near-zero wake
loop.

Per-pane registries (`images`, `virtuals`, `anims`, `relatives`, `prompts`,
`cwd`) are `Arc<Mutex<…>>`, snapshotted cheaply for rendering. A running kitty
animation schedules a redraw tick of about 30 fps; nothing ticks otherwise.

**Context-menu redraws skip the terminal lock when safe.** A highlight change
arms a one-shot hint to reuse the last pane snapshots. The fast path runs only
if every visible pane's id, output generation, size, order and card marks
match the pooled snapshot keys; any user event clears the hint, and any
mismatch falls back to a full snapshot. Opening a menu ends selection, split
and tab drags, so pointer motion cannot change terminal state behind it. A
reused snapshot stages its own output generations, so output that raced it
stays pending, and carries the captured cursor-blink bit so nothing reacquires
the focused `Term`.

## Shared workers

- **Desktop notifications.** One process-wide worker owns a 64-message
  `try_send` queue and calls the OS backend in order. A blocking or failing
  notification service never holds the event loop: a full queue drops later
  messages and logs once per saturated interval. Backend panics are caught per
  message. A normal exit gives admitted messages a bounded flush, preferring a
  prompt exit over guaranteed delivery. Linux keeps one D-Bus sender
  connection, because GNOME removes an app's notifications when its sender
  exits, with a reply timeout per call. A program notification the backend
  refuses is reported back by id only (`UserEvent::DesktopNotificationFailed`).
  How notifications are routed before they reach this worker is under
  [Bell and notifications](subsystems.md#bell-and-notifications).
- **System launchers.** URL clicks, Help and config editing run off the UI
  thread, at most four at once; local file-link checks have their own limit of
  four.
- **Profile inventory.** Every profile menu (the new-tab dropdown, the Profile
  submenu, the palette, profile cycling and the macOS menu bar) reads one
  event-loop-owned `profile_inventory` cache. One worker runs
  `Config::try_list_profiles` at startup, on config reload and on a
  five-second idle poll. A one-slot request channel coalesces invalidations and
  a latest-result slot coalesces notifications. Open menus keep the snapshot
  they opened with. Until the first scan completes, menus say no snapshot is
  available, and Next or Previous Profile never claims there are no profiles;
  a failed scan keeps the last good cache. Shutdown disconnects the worker
  without waiting on a stalled filesystem. Separate-process profile launches
  share one nonblocking validation permit per App; the launch worker
  revalidates the name before spawning and waits for the child without holding
  the permit.
- **Session writes** run on one worker; see
  [Session restore](subsystems.md#session-restore).

## Lua

The `LuaEngine` lives on the App and runs only on the main thread; `mlua`'s
`send` feature makes the handle `Send + Sync`, but Kettle never moves it.
Event hooks fire synchronously there. Side effects (`SendText`, `ExecAction`,
`Notify`, `SetTheme`) enter the engine's bounded queue and then one
process-wide App FIFO, both capped by command count and pending send bytes
(`app/automation.rs`). A side-effect call returns whether the first queue
admitted it, not whether it was delivered. The App runs a bounded number of
commands and bytes per event-loop turn. A backpressured head is kept
byte-for-byte and retried with exponential backoff, so later actions cannot
overtake it; its target pane is latched on the first attempt, and a closed
target drops it visibly instead of rerouting. Registries accept only the
emitted event names and cap callbacks, menu items, URL handlers and their
sizes (`lua.rs`); a rejected entry leaves the registry unchanged. A broken
plugin logs a warning and is skipped, never taking the terminal down.

## Unsafe code

Unsafe code is confined to narrow OS FFI and handle-ownership boundaries:
Windows named pipes and window APIs, `sendmsg`/`recvmsg` with `SCM_RIGHTS`,
signal setup, `pre_exec`, raw-fd adoption, the macOS libproc and `sysctl`
process walk (`kettle-remote/src/macos.rs`, the only module in that crate that
allows unsafe code), native media (AVFoundation, CoreMedia, AudioQueue,
PulseAudio, sandbox setup) and UTF-8 conversion after an explicit valid-prefix
check. Dynamic symbols are converted with `transmute` in
`kettle-ctl/src/process.rs` and `kettle-media-native/src/pulse.rs`, and with
`transmute_copy` in the macOS sandbox loader. Custom `Send` implementations
cover the Windows `CtlListener` pipe `HANDLE`, native audio `Output` handles
and AVFoundation `Frames` and `AudioFrames`; AVFoundation's `Keep` is also
`Sync` to share an asset's lifetime, never to make concurrent calls through it.
Every unsafe block and `unsafe impl` carries a `// SAFETY:` comment stating
its invariant, and the workspace denies `clippy::undocumented_unsafe_blocks`.
