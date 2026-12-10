# Threading model

Part of the [Architecture overview](../ARCHITECTURE.md). Which thread owns what, and the invariants that keep the UI thread from blocking.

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

Profile menus and actions on every platform read one event-loop-owned
`profile_inventory` cache, including the new-tab dropdown, terminal Profile
submenu, command palette, profile cycling and macOS menu bar. One owned worker
runs the bounded `Config::try_list_profiles` scan at startup, on config reload,
and after five-second idle polls to notice profile additions/removals that do
not touch the active config; a stalled scan has no completion-time guarantee.
A one-slot request channel coalesces invalidations, and a single latest-result
slot coalesces event-loop notifications. Redraw and pointer
dispatch only construct a menu from the latest completed cache. Completion updates
the inventory and native macOS menu model only. Open in-app menus and palettes keep
their opening snapshot, including rows, query, selection, typeahead and all saved
parent viewports; reopening takes the latest completed cache. Before the first
successful completion, non-action localized menu status and a pinned palette
status band explain that no completed profile snapshot was available at opening.
The band includes the full reopening explanation and Run/Select/Esc guidance;
it wraps independently of the editor and stays outside ranked actions and result
scrolling. The renderer's optional `ContextMenu::status` owns measured lines and
shared band/header/card bounds for painting, pointer containment, accessibility
dialog bounds and control diagnostics. At constrained heights the palette can
drop supplementary guidance, use compact status, or replace the decorative
input prefix with Esc when a status band cannot fit. The full accessible
explanation remains available. Ready snapshots have no band and retain the
existing picker layout. Accessibility also retains its independent full
input description and polite Status node.
The first successful completion publishes readiness even for an empty result.
Failures are logged and retain the last successful cache, including an
unconsumed successful worker result. Before any success, failures leave the
snapshot unavailable; Next/Previous Profile does not claim that no profiles
exist. The fallible config enumerator preserves the existing file/name
validation, link following, sorting and scan/profile caps. A missing profiles
directory is an empty scan; other root lookup, directory access, iteration,
metadata and cap failures return errors. Successful scans may also be empty. The Vec-returning
`Config::list_profiles` remains the compatibility wrapper for CLI callers and
returns an empty list on error. No permission repair policy or cap is added.
Shutdown disconnects the inventory worker without waiting on a potentially
stalled filesystem. Separate-process profile launches acquire one nonblocking
validation permit shared across all windows of an App; occupied admission
reports a localized notification. The launch worker revalidates exact name
membership with `Config::try_list_profiles` before spawning. RAII returns
admission on validation/spawn/thread-start failure, and a successfully started
child is retained before admission is released. The same already-started
worker then waits for that child independently of the validation permit, so
long-lived profile windows do not block later validations. There is no scan
completion-time guarantee or new limit on profile files or live children.

The [2026-11-01 scaling diagnostics](../SCALING-2026-11-01.md) retain the current
per-pane readers, renderer-owned font systems and bounded search slices. The
host did not qualify for calibrated standings. Thread and process-memory
observations, the incomplete 64-PTY campaign and pending-search controls do not
justify a shared read pump, shared mutable font system or search worker. This
is a decision to defer those changes pending measurements, not a performance
non-regression claim.

- **Main thread** — winit event loop, *all* GPU work, every window's
  tab/split tree (the `windows` map; dispatch is take-out/put-back, see
  [In-process multi-window](multi-window.md#in-process-multi-window)), input encoding, search/SSH overlays, session save/restore,
  cursor-blink and visual-bell timers (scheduled via
  `ControlFlow::WaitUntil` only while something animates, so an idle
  terminal does no work). The blink itself counts as animation, so it stops
  `cursor-blink-timeout` after the last keystroke, paste, focus change,
  pointer press in the terminal, or settings change, always on its visible
  phase. A selection drag holds the cursor solid (`cursor_held_steady`) and
  its release restarts the blink. Output does not restart it,
  as in kitty and Alacritty. Every restart goes through `restart_blink`, which
  shows the cursor and records the phase's edge one half-period ahead
  (`cursor_blink::restart_edge`). The next edge falls a half-period after the
  recorded one, so the cursor stays visible for one whole period before it
  first goes dark, and the half-period cadence resumes there. The scheduler's
  wake counts to the edge itself (`cursor_blink::wait_for_edge`), so the hold
  costs one wake, at its end. A DEC mode 12 change restarts the phase the same
  way but leaves the timeout running. Blink phase advances at the timer edge
  before the redraw request, so a delayed Wayland frame callback cannot enqueue
  the same phase repeatedly. On macOS an idle window hands the blink to the
  window server after one quiet half-period and stops waking for it (see
  [macOS cursor blink layer](rendering.md#macos-cursor-blink-layer)). Empty `Ime::Preedit` events normalize to absent
  state and
  do not reposition IME or request another frame unless visible preedit state
  actually changed. Terminal preedit has an opaque layer above terminal and card
  text. Its background follows the larger of the terminal-cell width and shaped
  text width, with glyphs clipped to that background and the pane. During
  composition, a visible terminal cursor becomes a thin caret so a solid block
  cannot hide the composition glyph. The visual bell is per pane: `drain_events`
  stamps each
  ringing pane in `WindowState::bell_flashes`, the frame builder turns each
  stamp into a `PaneView::bell_flash` ramp (`bell_flash_ramp`: instant on,
  quadratic ease-out over `BELL_FLASH_DURATION`), the idle loop keeps the
  ~30 fps wake alive while any stamp is younger than that and drops expired
  stamps with one erasing repaint, and `kettle-render` washes only that
  pane's rect under its text at `bell_flash_alpha`, which converts the
  configured CIE L* step (`bell-flash-intensity`, scaled by the ramp) into a
  linear-light alpha via `perceptual_wash_alpha` so every theme moves by the
  same visible amount.
- **The focused-bell mark** — a bell in the focused pane of the active tab
  sets `Pane::focused_bell` (for `bell = visual` or `both`), which marks the
  active tab (`classify_tab_activity`), the pane's titlebar and, with no
  strip, the native title. `record_bell_answer` clears it when the pane
  accepts a key, IME commit or paste, a pointer press in the pane clears it,
  and `App::sync_focused_bell`, run on every drain and window dispatch,
  clears it on any pane focus has left and repaints when the marked pane
  changes. OS window focus never clears it. The flash is held back by
  `motion_allowed` (`bell_flashes`); the mark is not.
- **Program notifications are routed before they reach the desktop.** OSC
  9/777 and `kettle.notify` go to `App::notify_from_program`. Their text is
  sanitized there (`notification_router::sanitize_text`: controls and bidi
  formatting characters removed, whitespace collapsed, capped at grapheme
  boundaries), as is the source tab title. `notification_router::Router`
  applies a per-source 2 s cooldown, which folds a burst into its newest
  message with a count and delivers it when the cooldown ends
  (`take_due`, woken by `next_due`), and 5 s identical-message suppression,
  both before `route` picks a toast (some Kettle window has focus) or the
  desktop (none has). A toast joins the window's `notification_toast::ToastQueue`
  (one visible, three waiting; repeats and overflow are counted on toasts,
  never by evicting the visible one), is painted through the update toast's
  painter as one of the overlay's notices, and keeps its time in the update
  toast's `ToastClock`. A paused clock (hover or assistive focus) reports full
  opacity, and resuming leaves at least three seconds, so a toast caught
  mid-fade shows whole and later fades from the start; each tick compares
  the opacity drawn before it with the one after and repaints once when a
  pause changed it (`ToastClock::needs_frame`). A desktop delivery is
  remembered in `PendingDesktop` (64 entries, 60 s) under the id the worker reports
  failures with, so a refused or failed one is queued as a toast in its own
  window. No path logs or stores the text.
- **One process-wide desktop-notification worker** — every OSC 9/777, Lua,
  command-completion, and internal diagnostic toast enters a 64-message
  `try_send` queue. The worker preserves order while calling the OS backend.
  Notification services are allowed to block or fail without holding winit's
  event loop; saturation drops later notifications and logs once per saturated
  interval instead of freezing terminal rendering, input, or control replies.
  Backend panics are caught per message so one platform failure cannot silently
  disconnect the dispatcher. The worker handle remains process-owned, and a
  normal GUI exit gives admitted messages a bounded 250 ms flush. If the OS
  service remains hung, Kettle favors a prompt exit over guaranteed desktop
  notification delivery. Linux retains one D-Bus sender connection across
  notifications: GNOME removes an app's notifications when that sender exits.
  Each call has a one-second reply timeout; a failed connection is replaced
  on the next message. Linux asks the server's capabilities once per
  connection and escapes `&`, `<` and `>` in bodies when it renders body
  markup. A tracked (program) notification the backend refuses, errors on or
  panics in is reported back to the UI by id only, over a bounded channel
  that wakes the event loop (`UserEvent::DesktopNotificationFailed`). macOS
  and Windows keep their native backends.
- **Monitor-DPI transitions are one layout transaction per window.** winit
  delivers Windows `WM_DPICHANGED` as `ScaleFactorChanged` before the
  `SetWindowPos`-driven physical `Resized`. The renderer adopts the new glyph
  scale in the first event, while a per-window coalescer defers surface, grid,
  recorder, and PTY resizing until the usable physical size arrives. An
  `about_to_wait` fallback commits from the live inner size only if no resize
  arrived. Zero-sized/minimized windows and renderer or GPU recovery retain the
  pending transition, so Kettle never sends an intermediate grid or duplicate
  `SIGWINCH` merely because a window crossed mixed-DPI monitors.
- **PTY geometry is one versioned grid-and-pixel transaction.** The UI derives
  exact text-area pixels from fractional renderer metrics and computes each
  restored or newly split leaf before spawning its child, so the process sees
  the correct initial winsize. Removal is the same transaction in reverse:
  reaping a pane whose child exited promotes its sibling into the whole
  rectangle, so the reap marks a resize and requests the frame that flushes it.
  Without that the survivor is painted at its new size from a live layout while
  its PTY keeps the geometry it had inside the split, and the child is never
  signalled. Grid reflow, image-cell conversion, and the
  published pixel extent use one `Term`-then-geometry lock order and cannot mix
  two resize generations. Desired geometry is tracked separately from the last
  native geometry that succeeded, which makes a failed native resize retryable
  on the next layout pass. Windows clamps ConPTY rows/columns to its signed
  16-bit boundary and skips synchronous `ResizePseudoConsole` calls when only
  the advisory pixel extent changed; Unix still publishes pixel-only winsize
  changes.
- **A codepoint Unicode renders as text is asked for a text face.** Nothing in
  the shaping stack consults `Emoji_Presentation`: cosmic-text takes the first
  family in its cascade whose cmap has the codepoint, and on macOS that is Apple
  Color Emoji for anything the text faces lack. So `⏺` U+23FA, which is one cell
  wide and text by default, would draw a square colour bitmap over a one-cell
  slot and cover the next column. The row builder therefore adds a per-cell span
  requesting a monochrome symbol face for those codepoints. Which codepoints
  those are is read out of the width table rather than a vendored list: every
  `Emoji_Presentation=Yes` codepoint is East Asian Wide, and `unicode-width`
  also widens an emoji-capable codepoint when U+FE0F follows, so one column
  alone and two with U+FE0F means exactly `Emoji=Yes, Emoji_Presentation=No`.
  The face is resolved once at renderer init from a short per-platform list, and
  a system with none of them keeps the platform cascade it had.
- **A grapheme presented as emoji is asked for the colour-emoji face**: one
  carrying U+FE0F, or a default-emoji base without U+FE0E
  (`fonts::emoji_grapheme_ranges`). The span covers the whole grapheme, so a
  flag's two regional indicators, a keycap or a ZWJ sequence is shaped in one
  face. Without it cosmic-text takes each codepoint from the first face in its
  cascade that has it, and on Linux FreeSans comes before Noto Color Emoji with
  regional indicators drawn as boxed letters. The grid's row builder adds the
  span per row. Tab labels, the GNOME header title, pane titlebars and the tab
  tooltip set their text through `fonts::set_chrome_text`, whose span asks for
  the face at regular weight: colour-emoji faces have one weight, and
  cosmic-text takes a named family only at exactly the weight asked for, so a
  bold title would otherwise get a bold text face. Chrome labels are measured
  and shortened by whole graphemes (`labels::display_width`,
  `take_cols_front` and `take_cols_back`), and a grapheme presented as emoji
  measures at least its emoji-sequence width, as the colour face draws it: a
  keycap or a text symbol with U+FE0F is two columns, though it sums to one by
  codepoint. `set_chrome_text` keeps the lines `set_text` gives the text and
  adds the spans per line, only on graphemes that are two columns as emoji
  sequences: U+FE0F after a base it does not apply to stays in the text face.
- **One parser thread plus one blocking pump thread per pane** — the pump reads
  the PTY master into a bounded recycled-buffer channel; the parser applies
  `Extractor::feed`, records image/side-channel chunks, drives text chunks into
  the `alacritty_terminal::Term` (behind a `Mutex` shared with the renderer),
  and wakes the UI. This split preserves parser deadlines without unbounded
  buffering. **Teardown invariant** (`Terminal::Drop`,
  `crates/kettle-core/src/term.rs`): it runs on the UI thread (a pane close drops the owned
  `Pane.term`), so it must **never `join()`** these workers. On Windows a
  ConPTY `read()` only unblocks once the pseudoconsole is *closed*, while
  `ClosePseudoConsole` itself can wait for conout to drain. Joining a worker or
  destroying that master on the UI thread can therefore make the window "not
  responding". Drop closes the writer when immediately available, moves child
  kill/reap and master destruction to a detached teardown worker, and
  **detaches** the parser handle. Unix checks cached child status before
  signaling, so it never signals a PID whose child was already reaped. Before starting that worker, Drop switches
  the pump into direct discard/drain mode; an interruptible bounded handoff
  lets it bypass a full parser queue, so draining cannot depend on parser or UI
  progress. The pump remains live while the worker closes the master; only
  after that close returns does the worker publish the reader stop flag. This
  is required before Windows 11 24H2, where
  [`ClosePseudoConsole`](https://learn.microsoft.com/en-us/windows/console/closepseudoconsole)
  may wait indefinitely if the output pipe is not closed
  or continuously drained. Windows 11 24H2 returns from that API immediately,
  but uses the same safe ordering. The workers own only moved values or `Arc`
  clones (no borrow of `Terminal`) and exit on their own. If teardown thread
  creation fails, Kettle logs, stops the reader cooperatively, and intentionally
  retains the native handles rather than entering an unbounded platform close
  on the UI thread.
- Output floods use a per-pane atomic wake gate and a per-window paint state
  machine. A renderable pane publishes at most one pending event-loop wake.
  Hidden, minimized, occluded, or renderer-unavailable panes retain paint
  damage without a redraw deadline and publish one paint wake when
  renderability returns. If a pane has an opt-in recorder/Lua output
  sidechannel, transport wakes remain enabled while hidden so its bounded queue
  drains; the visibility/recovery guards still prevent those wakes from
  entering presentation. The paint pacer
  advances `deferred → queued → presenting → idle` only after a presented
  frame; a failed presentation returns to `deferred` without a busy deadline.
  The pane latch stays closed throughout a deferred interval and reopens only
  when a real frame is about to snapshot generations. The one exception is a
  settled typed echo, inside the typing window where the pacer is bypassed:
  it reopens its panes' latches when it arms (see [Typed echo](terminal-core.md#typed-echo)). A queued wake that was
  already covered by a presented frame is acknowledged and then resampled,
  closing the race between the stale check and rearm. Visibility, recovery,
  reap, and renderer guards run before the pacer can enter `presenting`, so an
  early return cannot strand the state machine or create a near-zero wake loop.
  Per-pane
  registries (`images`, `virtuals`, `anims`, `relatives`, `prompts`, `cwd`)
  are `Arc<Mutex<…>>` snapshotted cheaply for rendering; a running kitty
  animation schedules a ~30 fps redraw tick (otherwise idle, no CPU). The
  extractor caps in-flight sequences (16 MiB) so a hostile stream can't hang
  or OOM — the cap is security-relevant: an SSH session into a constrained
  container can otherwise OOM-kill kettle by emitting unbounded image data.
- **Context-menu redraws are terminal-lock-free when safe.** Pointer/keyboard
  highlight changes arm a one-shot snapshot-reuse hint. Before taking the fast
  path, the UI compares every visible pane's stable id, atomic output
  generation, columns, rows, order and required card-mark collection with the
  pooled snapshot keys. Any
  intervening input/user event clears the hint, active pointer gestures disable
  reuse, and any key mismatch falls back to the full drain/snapshot path.
  Opening a menu also ends selection/scrollbar/split/tab gestures so
  `CursorMoved` cannot mutate terminal state behind it. A reused snapshot
  stages its exact visible-pane output generations into the presentation
  transaction while preserving the last committed generations for background
  panes, so racing output stays pending. It also carries the captured
  cursor-blink bit; both overlay construction and the event-loop blink
  scheduler use it instead of reacquiring the focused `Term`.
  Renderer text damage excludes the highlighted menu row but includes labels,
  enabled state, theme colors, anchor, and scroll window. The renderer still
  walks the cached snapshots and rebuilds its quad batches; the optimization
  avoids terminal capture and retained-text preparation, not all frame work.
  Menu measurement uses Unicode display columns with grapheme-safe ellipsis.
  The UI, renderer, and agent geometry endpoint consume the same clamped panel
  dimensions and expose or hit-test only rows that fit completely. Pointer
  hit-testing streams separator flags without a temporary collection, and the
  wheel clamp finds its final fitting suffix in one reverse pass; both are
  O(menu items).
- **System launchers** run off the UI thread for URL clicks, Help and config
  editing, with at most four active launches. Local file-link checks have a
  separate four-worker limit. Admission and launcher failures retain each
  action's logging and notification policy.
- **Lua VM** is parked on the App struct (single-threaded
  `LuaEngine`) — `mlua`'s `send` feature makes the handle `Send + Sync`
  but kettle never clones it across threads. Event hooks
  (`LuaEvent::Startup` / `TabAdd` / `TabClose` / `Bell` / `Output` /
  `PaneClose` / `PaneFocus` / `TitleChanged` / `UrlClicked`) fire
  synchronously on the App thread. Lua side-effects (`SendText`,
  `ExecAction`, `Notify`, `SetTheme`) first enter the Lua engine's
  bounded queue, then move immediately into one process-wide App FIFO.
  Both boundaries cap the queue at 1,024 commands and pending `SendText` at
  8 MiB; each `send_text` call is capped at 1 MiB. Side-effect calls return a
  Lua boolean reporting admission to the first queue, not eventual delivery.
  The App runs at most 16
  commands and 1 MiB of sends per event-loop turn. A backpressured head is
  retained byte-for-byte and retried on a 10–250 ms exponential deadline, so
  later actions cannot overtake it. Its target pane is latched on first
  attempt and a closed target is dropped visibly rather than rerouted.
  Registries are closed and bounded: only the nine emitted event names are
  accepted, with 256 callbacks per event, 256 menu items, and 256 URL
  handlers; menu labels are capped at 1 KiB, URL handler names at 256 bytes,
  and URL patterns at 4 KiB before Rust allocation. Registration returns a
  Lua admission boolean and a rejected entry does not mutate the registry. A
  broken Lua plugin
  `log::warn`s and is skipped — it never aborts the terminal
  ("broken plugin can't take down kettle" contract).
- **Broadcast fan-out** (via the `BroadcastScope` enum) is App-side
  target selection: on every keystroke the App
  walks `compute_broadcast_targets(scope, focus, in_tab, all)` and
  computes each target's effective keyboard mode independently before encoding.
  In particular, the pre-negotiation modified-Enter policy samples that pane's
  live Unix PTY line discipline plus foreground process group, or Windows OSC
  133 command state, and pairs it with the bounded background process snapshot.
  Only a narrow allowlist of known agent composers receives the unnegotiated
  fallback; nested shells, readline clients, unknown process trees, and stale
  Unix snapshots fail closed to plain Enter. A composer and the shell's own line
  editor in the same broadcast group therefore receive the safe encoding for
  their own context rather than the focused pane's encoding. The App then queues
  the encoded bytes to each target pane's input worker. The reader threads of
  the receiving panes pick up the echo through their
  normal byte-stream path.
- **Adaptive directional focus** is decided only for a physical non-macOS
  `Alt+Arrow` keybind. The App asks `Mux::pane_in_direction`, the same
  edge-overlap geometry used by `focus_dir`: a real neighbour consumes the
  chord and receives focus, while an outside-edge press stays unconsumed and is
  encoded for the PTY. Only visible panes count: zoom collapses `Mux::layout`
  to the focused pane, so `pane_in_direction` answers `None` in every
  direction and a zoomed tab passes the chord through exactly like a one-leaf
  tab (with or without a stale persisted zoom bit). The routing decision is one
  App helper shared with the `dispatch_keybind` control route, which reports
  `terminal_fallthrough` instead of dispatching and never writes PTY bytes. A
  two-set press/release ledger ensures that
  once any repeated press reaches the PTY, terminal ownership stays sticky
  through its release; otherwise the UI-owned press suppresses that release.
  Menu, automation and customized-action dispatch remain explicit application
  actions; a trigger the config binds itself never falls through. The macOS
  `Cmd+Opt+Arrow` / `Ctrl+Cmd+Arrow` defaults take the program-owned route
  below instead.
- **Program-owned keys** (`keybind-yield = auto`) extend the same routing
  helper. A handful of default (trigger, action) pairs carry a rule
  (`program_key_rule`): `Shift+Arrow` resize is program-first, and prompt
  jumps, scrolling, `Shift+Home/End` and tab switching go to the program only
  when Kettle's action would do nothing and the view is at the bottom. Pane
  focus (`Ctrl+Shift+N/P`, and `Cmd+Opt+Arrow` / `Ctrl+Cmd+Arrow` on macOS)
  does the same when the visible layout offers no pane to move to, and only
  while the pane's keyboard mode encodes the chord as itself: the key encoder
  must produce bytes that differ from the same key with any one modifier
  released (`chord_reaches_program_distinctly`), which plain legacy mode
  cannot do for `Ctrl+Shift+N` or for any Command chord. A
  trigger the config binds itself (`Config::keybinds_declared`) never yields,
  and nothing yields while broadcast input is on or the pane cannot take
  input. The decision reads one `KeyboardClaims` snapshot from the focused
  pane's terminal, and only after a pair matched: the keyboard protocol
  (kitty flags or `modifyOtherKeys`), mouse reporting, the alternate screen,
  scrollback position, whether a prompt jump would move the view, and whether
  shell integration shows the shell at its prompt (`shell_at_prompt`: a prompt
  mark and no command started since). A program owns the keyboard on the
  alternate screen or with mouse reporting, or with a keyboard protocol away
  from the prompt, so a fish prompt that pushes its own kitty flags keeps
  Kettle's chords, while a program reached over ssh is recognised by the modes
  it sets. Process names are never consulted. The search bar keeps only the
  adaptive focus rule, since the program cannot receive a key while the bar
  has the keyboard.
- **Allocation hot-paths**: the copies on the `App::drain_events` and
  `App::redraw` paths are load-bearing. `LuaEvent::Output(id, bytes)` copies the
  byte slice into a fresh `Vec<u8>` for the Lua callback (no
  shared ownership because mlua's `IntoLuaMulti` consumes the
  argument); `ContextMenuRow.label` clones the visible row text
  each frame the menu is open (~533 clones/frame in the worst
  case — the theme picker with nothing typed). Theme rows also carry a
  fixed-size swatch array, parsed once per bundled theme into a
  process-wide cache and copied per frame, so the picker never re-parses
  themes while it is open. The menu allocation is bounded
  by user interaction (only allocates while a menu or picker is OPEN) so
  the steady-state allocator pressure is zero. A `Cow<'static, str>`
  refactor of `ContextMenuRow.label` is the natural next step if
  this ever shows up in a profile; today it's not measurable
  against winit's per-frame work.
- **Synchronization and unsafe-code audit**: unsafe code is confined to narrow
  OS FFI/handle ownership boundaries (Windows named pipes/window APIs, libc
  `sendmsg`/`recvmsg`/SCM_RIGHTS, signal setup, `pre_exec`, raw-fd
  adoption, and the macOS libproc/`sysctl` process walk in
  `kettle-remote/src/macos.rs`, the only module that crate allows unsafe code
  in) plus UTF-8 conversion after an explicit valid-prefix check. Each
  site documents its ownership or validity contract. Native media adds
  AVFoundation/CoreMedia object and buffer lifetimes, AudioQueue output,
  PulseAudio output and sandbox setup. Dynamic-symbol conversions use
  `transmute` in `kettle-ctl/src/process.rs` (Windows process queries) and
  `kettle-media-native/src/pulse.rs`, and `transmute_copy` in the native
  macOS sandbox loader. Custom `Send` implementations cover the Windows
  `CtlListener`'s owned pipe `HANDLE`, native audio `Output` handles, and
  AVFoundation `Frames` and `AudioFrames`. AVFoundation's `Keep` implements
  both `Send` and `Sync` to share asset lifetime and atomic reference counts,
  without concurrent calls through the asset. Every unsafe block and
  `unsafe impl` carries a `// SAFETY:` comment stating its invariant, and
  the workspace denies `clippy::undocumented_unsafe_blocks`. Per-pane
  `Arc<Mutex<...>>` are contended only on PTY read or App snapshot; lock-hold
  times are O(bytes), designed to stay well under one frame's budget per drain
  even on fast scrolling.
