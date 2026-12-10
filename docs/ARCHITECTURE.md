# Kettle architecture

Kettle splits PTY streams through a dedicated image-protocol extractor ahead of
the VT engine, draws a shared terminal grid with its CPU or `wgpu` renderer,
and routes prompts, working directories, images, titles, and clipboard updates
to the UI over typed channels.

This page is the overview. Each section names the crates involved and links to
a deep dive under [`architecture/`](#deep-dives) for the details.

## Crate map

The `kettle` binary is the CLI and process entry point. Start with this table
to find the code responsible for a change.

| Crate | Owns |
|---|---|
| `kettle-vt` | VT and ANSI escape parsing |
| `kettle-core` | terminal state: grid, scrollback, selection, search |
| `kettle-render` | CPU and GPU rendering |
| `kettle-ui` | window, mux, and modal state |
| `kettle-config` | config files, keybinds, themes |
| `kettle-i18n` | Kettle-owned UI text, typed, in English and Spanish |
| `kettle-media` | bounded media jobs and results, caps and worker frames |
| `kettle-media-worker` | the media worker executable: early setup, limits, watchdog |
| `kettle-media-render` | what the worker renders: source loading, raster and SVG |
| `kettle-media-native` | the worker's native video code: trusted external decoders, run contained |
| `kettle-ctl` | control IPC |
| `kettle-remote` | SSH, Docker, Podman, kubectl, and LXC session detection |
| `kettle-state` | durable writes and advisory locking |
| `kettle-update` | signed release feed and self-update |
| `kettle` | the CLI and process entry point |
| `kettle-test-support` | shared test fixtures and drift guards |

The [crate graph](architecture/crates.md#crates) shows the dependencies
between these owners. Inside `kettle-ui`, `App` and its subsystem modules are
mapped in [Where the App's code lives](architecture/crates.md#where-the-apps-code-lives).

## Data flow

Each pane owns a PTY and its own terminal state. On the output path:

1. **Read.** A blocking pump thread reads PTY bytes and hands them to the
   pane's parser thread over a bounded channel of recycled buffers. A flood
   applies backpressure instead of growing a queue.
2. **Extract.** The `kettle-vt` extractor takes graphics (Sixel, kitty,
   iTerm2) and shell metadata (OSC 7 working directory, OSC 133 prompts) out
   of the stream and passes the remaining bytes to the VT parser.
3. **Update state.** On the same parser thread, `kettle-core` drives the VT
   parser (`vte` with `alacritty_terminal`), which updates the grid and
   scrollback. Graphics and metadata go to per-pane registries and to the UI
   as typed events.
4. **Wake.** The parser bumps the pane's output generation and wakes the UI
   event loop, which coalesces redraw requests.
5. **Snapshot.** On redraw, the UI thread copies each visible pane's grid
   into a `PaneSnapshot` (`kettle-render`) while it holds the pane's terminal
   lock, then releases the lock.
6. **Render.** `kettle-render` builds a frame from the snapshots and the UI
   chrome. The default renderer is CPU on Linux and GPU on macOS. Both
   backends use the same draw order, and CPU frames go through a Wayland or
   X11 presenter.

On the input path, the UI encodes keys, mouse reports and pastes and hands
them to the pane's input worker, which writes to the PTY in bounded chunks.
Protocol replies (DSR, DA, OSC queries) use a separate priority lane with its
own budget, and pastes have their own budget, so a full-size paste cannot
starve typing.

```mermaid
flowchart LR
    accTitle: Data flow through the Kettle process
    accDescr: PTY bytes pass the extractor and VT parser into the grid that the renderer draws, while the window loop handles control requests, input, and media jobs.
    shell["Shell or terminal app"] -->|"PTY bytes"| pump
    ctl["kettle ctl"] -->|"Local IPC"| control
    send["kettle --remote-send"] --> spool["Remote spool file"]
    spool -->|"Claim batch"| app
    subgraph ui["Kettle UI process"]
        pump["PTY pump"] --> extract["Graphics and metadata extractor (kettle-vt)"]
        extract -->|"Remaining bytes"| vt["VT parser: vte + alacritty_terminal (kettle-core)"]
        vt --> state["Grid and scrollback (kettle-core)"]
        state -->|"Snapshot under lock"| render["Renderer (kettle-render): Linux CPU / macOS GPU by default"]
        control["Control server"] --> app["Window event loop (kettle-ui)"]
        extract -->|"Graphics and metadata"| app
        app --> render
        app -->|"Input"| input["Input worker"]
    end
    input -->|"Bounded writes"| shell
    app -->|"Preview job"| media["Media worker process"]
    media -->|"Preview result"| app
    render --> desktop["Window presentation"]
```

Deep dives: [Terminal core](architecture/terminal-core.md) (per-pane data
flow, scrollback storage, search),
[Extractor and graphics](architecture/graphics.md), and
[Rendering](architecture/rendering.md) (see
[Renderer backends](architecture/rendering.md#renderer-backends) and
[CPU presentation](architecture/rendering.md#cpu-presentation-linux)).

## UI and mux

The UI process runs a winit event loop and can host multiple windows.
`kettle-ui`'s `App` holds every window in one map and keeps the process-wide
state: config, the event-loop proxy, the control server and the Lua VM. Each
window's `WindowState` holds its winit window, its renderer, its `Mux` (the
tab and split tree) and its input and overlay state. Each pane in a `Mux` has
its own terminal state and PTY.

Modal UI (Settings, the command palette, search, pickers, context menus and
dialogs) is state in `kettle-ui`; `kettle-render` lays out and draws it. A
control request runs on the same main thread as window events, so it sees the
same `Mux` trees as the renderer without a separate lock.

Deep dives: [Multi-window app and window chrome](architecture/multi-window.md),
[Desktop subsystems](architecture/subsystems.md) (menus, plugins, Settings,
detachable tabs, session restore) and [Clipboard and paste](architecture/clipboard.md).

## Threads and processes

PTY pump and parser threads run inside the UI process. The media worker is a
separate process that sends its results back to the UI.

| Where | What runs there |
|---|---|
| Main thread | The winit event loop, all GPU work, every window's tab and split tree, input encoding, overlays, session save and restore, and cursor-blink and bell timers. It waits instead of polling, so an idle terminal does no work. |
| Each pane | One blocking PTY pump thread, one parser thread, and one input worker. |
| Shared workers | Profile scans, desktop notifications, session writes, system launchers (URL clicks, Help, config) and PTY teardown run off the main thread. |
| Control connections | Each `kettle ctl` connection is admitted on its own thread, then dispatched to the main thread as a `UserEvent::Ctl`. |
| Media worker process | `kettle-media-worker`, a separate executable shipped beside Kettle on Unix, serves one preview job or playback session per process. It closes inherited descriptors early, makes itself non-dumpable, applies resource limits and runs under a watchdog. Linux sound uses the same executable in a PCM-only role. |

`kettle ctl`, `kettle exec` and `kettle mcp` run as separate processes from
the same `kettle` binary.

`kettle ctl` talks to the opt-in control server over a Unix socket or Windows
named pipe. The server checks the peer and method permissions before
dispatching to the app. The legacy remote spool is also local.
`--remote-send` appends commands to the file selected by `--remote-file`, and
a watching UI process claims a bounded batch under a shared advisory lock.
Delivery is at most once.

Deep dives: [Threading model](architecture/threading.md),
[Agent control plane](architecture/control-plane.md) and
[Media worker and inline media](architecture/media.md).

## Invariants and trust boundaries

Terminal output, control messages, recordings, configuration, sessions, update
archives and installer paths may carry untrusted or private data. These rules
hold across the crates:

- **Terminal bytes are untrusted.** The extractor and parser enforce bounds.
  The extractor caps an in-flight sequence at 16 MiB, so a hostile stream
  cannot hang or exhaust memory. See
  [why the extractor sits in front of the VT engine](architecture/graphics.md#why-the-extractor-sits-in-front-of-the-vt-engine).
- **Queues are bounded.** The pump channel, the input worker's lanes and the
  desktop-notification queue have explicit byte or message budgets. A full
  queue applies backpressure or drops with a log line; it does not grow.
  See [Terminal core](architecture/terminal-core.md).
- **The main thread never waits on a worker.** Closing a pane never joins its
  threads: PTY teardown runs on a detached worker, because a Windows ConPTY
  close can wait for output to drain. See [Threading model](architecture/threading.md).
- **Local IPC has its own admission policy** for read, mutation and display
  methods. See [Agent control plane](architecture/control-plane.md).
- **Updates are verified.** The updater verifies signed release metadata and
  checks archive paths and sizes before installation. See
  [update verification](UPDATES.md#verification-and-recovery).
- **Media runs out of process.** Previews use authorized inputs and bounded
  decoding in the worker, with confinement required for video, PDF, HEIF and
  AVIF. Kettle runs only the worker beside its own executable, never one from
  `PATH`, and on macOS checks its code signature. See
  [Media worker and inline media](architecture/media.md).
- **State files are private and replaced atomically.** `kettle-state` creates
  private directories, replaces files durably and takes advisory locks. See
  [Crates and code layout](architecture/crates.md).
- **Unsafe code stays at OS boundaries.** It is confined to narrow FFI and
  handle-ownership code. Every unsafe block carries a `// SAFETY:` comment,
  and the workspace denies `clippy::undocumented_unsafe_blocks`. See
  [Threading model](architecture/threading.md).

## Key design choices

| Concern | Choice | Why |
|---|---|---|
| VT engine | `alacritty_terminal` + `vte` | Battle-tested vs vttest/vim/tmux; avoids re-deriving the xterm long tail. |
| Images/OSC | in-house `Extractor` ahead of the engine | Adds Sixel/kitty/iTerm2 + OSC 7/133 without forking the engine. |
| Text | `glyphon` (cosmic-text) + a cell-locked instanced glyph pass | Pure-Rust shaping + fallback + GPU atlas; ligatures + Nerd glyphs. Pane text is pinned to the cell grid via `glyphpipe.rs` using cosmic-text's `SwashCache`; glyphon still draws chrome / menus / the cursor glyph. |
| Window/GPU | `winit` + `wgpu` | One codebase for X11/Wayland/Win32/Cocoa; offscreen self-test in CI. |
| PTY | `portable-pty` | Uniform Unix + Windows ConPTY. |
| Config | Ghostty `key = value` | Ships the Ghostty theme set verbatim; familiar to users. |

Correctness is guarded by an extensive workspace test suite —
end-to-end VT-conformance driving this exact `vte`+`alacritty_terminal`
path, plus pure-unit coverage of the kitty decoder / placeholder /
animation / relative logic, the fuzzy matcher and command palette.
See [Test coverage](testing/coverage.md) for the per-crate breakdown
(run `cargo test --workspace` for today's count).

Leave macOS Ctrl+Option+Arrow available to VoiceOver. Keep Cmd+[ and Cmd+] out
of the default pane-navigation bindings while the keybind grammar lacks
physical-key triggers that could avoid keyboard-layout and zoom conflicts.

Keep bundled shell integration MIT-compatible: implement OSC 7/133 behavior
from the protocols rather than copying GPL-derived shell scripts.

## Deep dives

- [Crates and code layout](architecture/crates.md): the crate graph, the
  localization, persistence and configuration crates, and the `kettle-ui`
  module map.
- [Terminal core](architecture/terminal-core.md): per-pane data flow, output
  generations, <a id="scrollback-row-storage"></a>[scrollback row storage](architecture/terminal-core.md#scrollback-row-storage),
  typed echo, Unicode grapheme cells, synchronized output and the frame hold,
  search, extended colours and transcript stripping.
- [Extractor and graphics](architecture/graphics.md): the extractor ahead of
  the VT engine and the kitty graphics pipeline.
- [Rendering](architecture/rendering.md): `kettle-render` modules, CPU and GPU
  backends, CPU presentation on Linux, render pass order and cursor layers.
- [Threading model](architecture/threading.md): which thread owns what,
  output pacing, teardown, and the unsafe-code audit.
- [Multi-window app and window chrome](architecture/multi-window.md): windows,
  macOS and Linux titlebars, activation, the quick terminal and process exits.
- [Desktop subsystems](architecture/subsystems.md): context menus, plugins,
  Settings, per-pane titlebars, background images, detachable tabs, session
  restore and automatic shell startup.
- [Clipboard and paste](architecture/clipboard.md): clipboard backends,
  <a id="private-clipboard-images-and-video-receipts"></a>[private clipboard images and video receipts](architecture/clipboard.md#private-clipboard-images-and-video-receipts),
  and paste consent.
- [Agent control plane](architecture/control-plane.md): `kettle ctl`,
  `kettle exec` and `kettle mcp`, the protocol, policy, transport and
  discovery.
- [Media worker and inline media](architecture/media.md): the media crates and
  worker process, inline media cards and the video viewer.
- [Archived Windows performance evidence boundary](architecture/archived-windows-perf.md):
  the Windows comparison harness that Kettle 4.0 removed.
