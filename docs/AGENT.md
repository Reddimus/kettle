# Automation, MCP, and agent previews

Kettle works with AI coding agents (Claude Code, Codex, agy and your own tools)
inside panes, and lets programs drive it through headless runs or a local
control server that is off by default. From 6.2.0, [Windows 11 x64](INSTALL.md#windows-11-x64)
supports `kettle exec` through ConPTY and local control through a Windows
named pipe. Agent previews require the media worker on macOS or Linux.

- **Jump to:** [Control plane](#control-plane) ·
  [`kettle exec`](#kettle-exec--headless-one-shot) ·
  [`kettle ctl`](#control-server--kettle-ctl) ·
  [`kettle mcp`](#kettle-mcp--mcp-server) ·
  [Agent previews](#showing-media) ·
  [Security & threat model](#security--threat-model)

## The three entry points

```
kettle exec  -- <argv…>     # headless one-shot: run a command, stream its output
kettle ctl   <method> …     # drive a RUNNING kettle (list panes, read, send, run)
kettle mcp                  # MCP server: expose all of the above as agent tools
```

## Control plane

```mermaid
flowchart LR
    accTitle: Agent control plane
    accDescr: An MCP client runs headless commands through kettle exec, or reaches a running Kettle through kettle mcp or kettle ctl and the off-by-default control server.
    subgraph agent["AI agent (Claude Code / Codex)"]
        cc["MCP client"]
    end
    subgraph oneshot["Headless one-shot"]
        exec["kettle exec<br/>(no window)"]
        pty1["real PTY<br/>(VT emulation)"]
        exec --> pty1
    end
    subgraph gui["Running kettle (GUI)"]
        srv["control server<br/>(off by default)"]
        app["App main thread<br/>(self.mux)"]
        panes["panes / Terminals"]
        srv -->|UserEvent::Ctl| app
        app --> panes
    end
    cc -->|kettle_run| exec
    cc -->|"list_panes / read_screen / screenshot<br/>send_text / send_keys<br/>perform_action / wait_for / run_command"| mcp["kettle mcp"]
    mcp -->|spawn| exec
    mcp -->|"kettle-ctl client"| ipc["local IPC<br/>Unix socket / Windows named pipe"]
    ctl["kettle ctl"] -->|kettle-ctl client| ipc
    ipc --> srv
    classDef off fill:#1a1b26,stroke:#7aa2f7,color:#c0caf5;
    class srv,ipc off;
```

The protocol, transport, discovery and client live in the UI-free
**`kettle-ctl`** crate. The GUI hosts the server; `kettle ctl` and `kettle mcp`
are clients. Registry entries carry a `kind` (`"gui"` today), so the planned
session daemon ([MUX-SERVER-DESIGN.md](MUX-SERVER-DESIGN.md)) can host the same
server without breaking clients.

## `kettle exec` — headless one-shot

Run a command under a real PTY (full VT emulation) with no GPU and no window,
and stream its output to stdout:

```sh
kettle exec -- python -c "print(2+2)"           # → 4
kettle exec --strip-ansi -- ls --color=always   # plain text, escapes stripped
kettle exec --json -- some-tui                   # NDJSON: start/output/title/exit
kettle exec --timeout 5 -- slow-thing            # bounded teardown + exit 124
kettle exec --record run.cast -- make            # also save an asciicast trace
```

Output is raw PTY bytes by default, plain text with `--strip-ansi`, or one JSON
object per line with `--json`. `--cols` and `--rows` set the terminal size
(default: the console's, else 80 by 24). `--cwd DIR` (MCP `kettle_run`'s
`cwd`) must name an existing directory; without it the command runs in the
current directory (for `kettle_run`, the MCP server's). A missing directory
exits 125 without starting the command: Kettle never falls back to HOME.

**Exit status.** The child's own code, or on Unix `128 + signal` for a child
killed by a signal (143 SIGTERM, 137 SIGKILL, 130 SIGINT), so automation can
tell a killed command from `exit 1`. Kettle's own codes:

| Code | Meaning |
|---|---|
| 124 | `--timeout` expired and teardown of the owned processes was verified |
| 130 | MCP cancellation, or SIGTERM/SIGINT sent to `kettle exec`, with teardown verified |
| 74 | writing or flushing stdout failed, with teardown verified |
| 125 | an internal error, or teardown could not be verified |
| 75 | Windows only: a staged update waits for another Kettle window to close; no work ran |

The timeout covers trailing output too. If stdout is still stalled at the
deadline, Kettle drops what the consumer cannot take, returns 124 and warns on
stderr. A consumer that is still reading gets up to 250 ms for the last write,
so `--json` output ends with the exit event. Output that was not fully
delivered never reports success.

**What Kettle stops.** Kettle owns the PTY's session on Linux and macOS, so
timeout or cancellation stops the PTY session's live process groups (including
`setpgid()` descendants in the same session). A descendant that calls `setsid()`
leaves that boundary. On Linux, `kettle exec` is a child subreaper, so such a
descendant is reparented to it and killed on timeout or cancellation; where the
kernel refuses a subreaper, those paths report 125. On macOS, Kettle uses
process audit tokens to stop separate groups. If the OS lacks token-based
signaling and a separate group survives, Kettle reports 125. A `setsid()`
descendant can outlive a macOS run. Normal completion leaves detached processes
such as daemons running. Kettle checks ownership with the kernel.

macOS runs MCP commands in process. Linux MCP runs each command in its own
supervising `kettle exec` child. Cancellation sends
SIGTERM, waits five seconds, then sends SIGKILL and reports 125, and the
command's timeout plus ten seconds bounds a stuck supervisor. Windows uses a
kill-on-close Job Object.

**Recording.** `--record PATH` writes the output to a private asciicast file
with the same writer as the [session recorder](RECORDING.md). Kettle locks the
file and refuses links and non-regular files before it creates the PTY (exit
125). Capture stops at an event boundary before 512 MiB; an overloaded queue or
a write failure stops capture with a note on stderr but leaves the command
running. Closing the recording adds at most two seconds to teardown.

### Stdin forwarding

Piped or redirected stdin is forwarded to the child PTY; an interactive
terminal and `/dev/null` are not.

```sh
printf 'hello\n' | kettle exec --strip-ansi -- sh -c 'read x; echo "got:$x"'
```

At EOF on Unix, Kettle reads the child PTY's live `termios`. In canonical mode
it sends the PTY's VEOF character once, or twice when the input ends with an
unterminated line, following the line discipline's mappings and `EXTPROC`. If
the child is in raw mode, has VEOF disabled, or the state is ambiguous, Kettle
keeps the PTY open and prints a diagnostic instead of guessing: a raw-mode
program needs its own delimiter or `--timeout`. MCP `kettle_run` gives the
child no stdin; use `kettle exec` for stdin-driven commands.

Headless runs have no clipboard: the DA1 reply omits extension `52`, and OSC 52
reads get an empty reply. Replies to terminal queries use a 64-message priority
queue, so a child that floods queries without reading the replies fails with
125 instead of blocking timeout or cancellation. The VT event queue holds 1,024
events; state events (bells, titles, cursor blink, OSC 52 writes, exit) are
latched, keeping the newest.

### Windows

The child runs under ConPTY, which differs from a Unix PTY:

- Raw output includes ConPTY's start-up sequences and is a re-rendered screen.
  Use `--strip-ansi` (MCP `kettle_run` strips by default) for assertions.
- A command that exits in well under 50 ms can lose output to ConPTY's screen
  differ, despite a short settle drain.
- ConPTY can hold its output open after the child is gone. Kettle closes the
  pseudoconsole after a quiet window once the Job Object is empty, waits for
  the real EOF, and fails after five seconds if the close sticks.
- The child starts suspended and joins its Job Object before it runs, so
  descendants cannot escape the timeout. Exit code 259 propagates normally.
- Piped bytes are forwarded, but ConPTY has no input half-close: a child that
  waits for EOF needs its own delimiter or `--timeout`. A Linux build of
  Kettle inside WSL uses the Unix path. Windows Kettle running `wsl.exe`
  still uses ConPTY.

## Control server + `kettle ctl`

The control server lets another process inspect and drive a *running* Kettle.
It is **off by default**. Turn it on for one launch with `kettle --agent-server
full`, or set `agent-server = full` in the [config file](CONFIG.md). Modes: `off` (no server), `read-only` (read the screen, list panes, subscribe)
and `full` (also send input and run commands). Read the
[threat model](#security--threat-model) before turning it on.

### Control and display policy

Two settings decide what a client may do. `agent-server` grants control;
`agent-display` (Settings → Agents → Agent previews) lets agents show media
without granting control. Every method needs one capability:

| Capability | Allowed when | Methods today |
|---|---|---|
| Read | `agent-server` is `read-only` or `full` | `get_state`, `list_tabs`, `list_panes`, `read_screen`, `read_cells`, `ui_geometry`, `subscribe`, `wait_for` |
| Mutate | `agent-server = full` | `screenshot`, `send_text`, `send_keys`, `dispatch_ui_key`, `dispatch_keybind`, `send_mouse`, `resize_window`, `perform_action`, `run_command` |
| Display | `agent-server = full`, or `agent-display` on | `show` |

The server runs when either setting allows something; with `agent-server = off`
and `agent-display` on, it is display-only. With both off, Kettle creates no control
socket, named pipe or registry entry.

Each connection thread checks a request's capability first, then the parameter
shape every method shares, and only then routes it. A refused request does no
work, so a display-only client learns nothing from parameter errors and cannot
start a wait. A refused `subscribe` leaves the connection answering requests.
The refusals are fixed texts:

| Code | Message |
|---|---|
| `display_only` | This display-only connection cannot read terminal contents or geometry. |
| `read_only` | This connection cannot perform control mutations. |
| `display_disabled` | Kettle previews are off or Kettle is not running. The user can turn on Agent previews in Kettle Settings; display enables immediately. Claude integration needs a new pane/session. Do not change configuration or retry. |

`--agent-server MODE` and `--agent-display on|off` override the config for one
launch, in either order. `--agent-server off` alone also turns display off;
pair it with `--agent-display on` for a display-only launch. `agent-server`
applies at launch only. Turning display on, in Settings or the config file,
applies at once, to open connections too, and starts the server if none runs;
a launch flag still wins over a reload. Turning display off applies at the next
launch. `get_state` reports the policy in force as `policy: {server, display}`.

### `kettle ctl`

Drive a running Kettle with `kettle ctl`:

```sh
kettle ctl get_state                                   # version, theme, pid, mode
kettle ctl list_panes                                  # id / tab / cwd / size / focus
kettle ctl read_screen                                 # focused pane's visible text
kettle ctl read_screen --pane 3 --json '{"scrollback_lines":200}'
kettle ctl read_cells --raw                            # text cells + underline/strikeout attrs
kettle ctl ui_geometry --raw                           # window/tab geometry for UI diagnostics
kettle ctl send_text --text "ls -la"                   # type into the focused pane
kettle ctl send_keys --keys "enter"                    # …then press Enter
kettle ctl send_keys --keys "escape,:,w,q,enter"       # press keys/chords
kettle ctl send_mouse --json '{"event":"click","x":20,"y":10,"button":"left"}'
kettle ctl resize_window --json '{"width":900,"height":560}'
kettle ctl perform_action --text "start_search"        # dispatch app chrome actions
kettle ctl dispatch_ui_key --keys "n,e,e,d,l,e,enter"  # drive the open modal (Search here); never PTY input
kettle ctl wait_for --text "INSERT" --json '{"timeout_ms":5000}'   # block until on screen
kettle ctl wait_for --regex '(?m)\$$'                  # or wait for a pattern
kettle ctl run_command --text "cargo build"            # run + wait for the result
kettle ctl events                                       # stream the event feed (NDJSON)
kettle ctl schema                                       # the protocol's JSON Schema (no Kettle needed)
kettle ctl get_state --pid 12345                        # target a specific kettle
```

`--text` is literal: `\n` is not decoded, so press Enter with `send_keys`.
`kettle ctl events` prints `kettle ctl: listening for events` on stderr once
subscribed, so a script can wait for that line.

### Using Kettle from your own tool

A tool shows media with `kettle show` (with `--inline`, as a card under its own
output) and drives everything else with `kettle ctl METHOD --json '{…}' --raw`,
which prints the reply's `result` as one JSON line. `kettle ctl schema` prints
the protocol's JSON Schema (draft 2020-12, `$id` `urn:kettle:control:v1`)
without a running Kettle: the request and reply envelopes, every error code,
the events, and each public method's params and result. The results of
`ui_geometry` and `dispatch_keybind` are diagnostic and left open. Schema
string lengths count characters, so the byte limits are in the descriptions.
`agent_launch` and `card_pickup` serve Kettle's own adapters, are not in the
schema, and change with them. Only `kettle ctl` and `kettle show` are
supported to contact the server directly, since a client must find the server
and claim its caller as they do.

### Methods (protocol v1)

| Method | Mode | Result |
|---|---|---|
| `get_state` | read-only | version, pid, mode, `policy` (`{server, display}` in force), `caller` (see [Which pane is calling](#which-pane-is-calling)), theme, focused pane, `windows`, `focused_window`, `window_title`, `features`, and `media`: `{availability}`, `checking` until the first check ends, then `available` or `unavailable` with a `reason` (`worker_missing`, `unsafe_worker_file`, `unverified_worker`, `no_install_location`, `unsupported_platform`, `check_failed`, `not_configured`, or `stuck_workers`: two killed workers would not exit, so media is off until Kettle restarts), plus `video: {decoders, gstreamer: "not_used"}`, the decoders tried in order (`["avfoundation", "ffmpeg"]` on macOS, `["ffmpeg"]` on Linux, `[]` on Windows). Asking never waits or starts a worker; each ask starts a fresh check in the background |
| `list_tabs` | read-only | every window's tabs: `window` (seq), index, title, active, pane ids |
| `list_panes` | read-only | every window's panes: id, `window` (seq), tab, title, cwd, cols/rows, focused, argv, child_pid, agent_attached, read_only, optional `exited`, `media_shelf` (see [Showing media](#showing-media)) |
| `read_screen` | read-only | visible text, cursor, `cursor_visible` (DEC ?25), history metadata and selection range; `include_selection: true` adds the selected text when it is at most 128 KiB (else `selection_truncated`); `scrollback_lines` adds that much history for command-output capture |
| `read_cells` | read-only | visible cell grid plus underline variants, strikeout and underline-color presence, for renderer checks without OCR |
| `ui_geometry` | read-only | live window, pane, tab, modal and preview geometry plus renderer counters (see [`ui_geometry`](#ui_geometry)) |
| `screenshot` | full | save a live PNG (`pane`, `full_window`, `path`, or all four window-relative physical-pixel `crop_*` fields) |
| `subscribe` | read-only | switches the connection to the event stream |
| `wait_for` | read-only | block until the screen matches `text`, `regex` and/or `quiet_ms` (all must hold); `timeout_ms` defaults to 30,000 and `poll_ms` to 100 (clamped 50–5,000). Returns `{matched, elapsed_ms, polls}`; a timeout is `matched: false`, not an error. Runs on the connection thread, never blocking the UI. The regex sees right-trimmed lines joined by newlines, so anchor line ends with `(?m)` |
| `send_text` | full | type text into a pane (`pane`, `text`) |
| `send_keys` | full | press 1–1,024 keys (`pane`, `keys`), each token at most 64 bytes, 64 KiB of encoded bytes in all. Tokens are key names (`escape`, `enter`, `tab`, `backspace`, `delete`, `insert`, `space`, arrows, `home`/`end`, `pageup`/`pagedown`, `f1`–`f12`), chords with `ctrl`/`alt`/`shift`/`super`, or single characters (case kept). Encoded as GUI keystrokes against the pane's live modes (DECCKM, kitty keyboard); every token parses before any byte is sent |
| `dispatch_keybind` | full | diagnostic app-keybind dispatch (`logical`, `physical`, `mods`) through the real keyboard resolver. Unmatched chords are not typed into the terminal, but a matched action can write PTY bytes (`SendText`, such as macOS Cmd+Backspace sending Ctrl+U) or start processes. Returns the candidate triggers, matched action, whether a modal blocked it, and `terminal_fallthrough: true` when the real keyboard would hand the chord to the program: a default `Alt+Arrow` focus chord with no visible pane that way, or under `keybind-yield = auto` a default chord the program owns (see [Keys a program shares with Kettle](TERMINAL-CLIENT-COMPATIBILITY.md#keys-a-program-shares-with-kettle)) |
| `dispatch_ui_key` | full | press 1–64 key tokens (each at most 64 bytes) in the open Kettle modal, checked in this order: a confirmation, a context menu, quick select, the command palette, the theme picker, Settings and its inline editors, the layout picker, global search, the SSH launcher, the title editors, Search, or the preview viewer / focused lane. Each modal handles them with its own key handler, and a token Search does not use runs the Kettle shortcut bound to it. Nothing is written to the PTY as input, but a modal's own Enter can run its action, which may (the palette's command, an SSH session, `kettle --layout`). All tokens validate first, the batch stops if the modal closes, and no open modal is an error. The reply names the modal |
| `send_mouse` | full | mouse input (`event`: `move`/`press`/`release`/`click`/`wheel`, window-relative `x`/`y`, `button` (`left`, `middle`, `right`, `back`, `forward`), optional `mods`). A wheel takes either `wheel_lines` (whole lines; a mouse-reporting program gets one report per three lines, at least one) or `wheel_delta` (raw detents, fractions allowed, through the real sub-detent accumulator like a precision touchpad, one report per whole detent; on macOS an isolated sub-notch detent reports at once). Synthetic motion does not move the OS cursor |
| `resize_window` | full | resize a window's client area (`window`, `width`, `height`) through the normal resize path; a size the renderer cannot draw is reduced, and `applied` reports the size used |
| `perform_action` | full | run a named Kettle action (`action`, for example `start_search`, `command_palette`, `new_ssh`, `hint_mode`, `edit_tab_title`), for app chrome rather than pane input. The control-only `focus_window` shows and focuses a window without toggling it |
| `run_command` | full | run `command` in a pane and reply `{exit_code, duration_ms, output, output_truncated}`; output keeps the newest 10,000 lines, then 512 KiB, and `output_truncated` says whether either cap dropped any (see [`run_command`](#run_command)) |
| `show` | display | put media on the shelf of the caller's pane and reply `{pane, verified, window, item, kind, width, height, warnings}` once it is there (see [Showing media](#showing-media)) |

**Targets.** A Kettle process can have several windows. `list_tabs` and
`list_panes` cover them all, ordered by window seq; `index`, `tab`, `active`
and `focused` are within a window. Pane ids are process-global and survive tab
moves, and an explicit `pane` targets a pane in any window (without one, the
focused window's focused pane). An explicit `pane` or `window` must be an
unsigned integer naming a live target; a stale or malformed one is an error,
never a fallback to the focused one.

**Paging.** `list_tabs`, `list_panes`, `read_screen` and `read_cells` take
`limit` (1–4,096). When `truncated` is true, repeat the same call with `cursor`
set to `next_cursor` and `snapshot` set to `snapshot`. The snapshot binds to
parameters such as `pane` and `scrollback_lines`, and `stale_snapshot` means the
terminal changed between pages, so start again. `read_screen` sets
`text_truncated` when one line alone passes its 256 KiB text budget; a scrape
past 512 KiB returns `response_too_large`.

**Limits.** A request is at most 1 MiB and a response or event 768 KiB, and
peers send exactly `v: 1`. The server admits eight peers. A connection must
send its first frame within 30 seconds and finish each line within five; writes
have five seconds. Replies that wait on the UI have a 610-second ceiling (the
longest `run_command` is 600 seconds), and subscribers get a keepalive every 20
seconds so an unread stream is eventually reclaimed. These protect
availability; they are not permissions.

A client request that ends without its response (a deadline, a cancellation,
malformed data) closes that connection, since the late response would be read
as the next call's; a request that never reached the wire does not. `kettle ctl`
and the MCP bridge open a connection per call; an embedder that keeps one open
must reconnect. A cancelled or timed-out mutation may already have happened,
and the error says so.

### `run_command`

`run_command` types the command into the pane's shell and waits for the shell
integration's OSC 133 marks ([SHELL-INTEGRATION.md](SHELL-INTEGRATION.md)).
When the bundled Bash, Zsh, Fish or PowerShell integration announces support,
Kettle matches the command's own begin and end tokens, so output and duration
start at that command and unrelated completions cannot end the request.
Multiline commands use bracketed paste in Bash and the editor's own insertion
in Zsh, Fish and PowerShell. Bash 3.2 and Bash in vi mode use the older
generation-based matching.

- `require_correlation: true` (a JSON boolean) refuses, before writing input,
  a pane or command that cannot be matched this way. Check
  `get_state.features.command_correlation == 1` first, as `kettle ctl` and the
  MCP bridge do: older servers ignore unknown fields.
- Once a matched command starts, another call returns `busy`, sending nothing,
  until the next prompt. Wait for that prompt and retry.
- Matching does not reserve the shell's input: a foreground reader started by
  queued input can consume a later submission. Use an ordinary interactive
  prompt, and inspect the pane before retrying a timed-out command with side
  effects.
- Without shell integration there is no end mark: the call returns
  `{timed_out: true, …}` after `timeout_s` (default 15), with the output, and
  a hint to add `kettle --shell-integration <shell>` to the shell's startup.

A pane with **Read only** on (right-click menu, `toggle_read_only`) rejects
`send_text`, `send_keys` and `run_command` with `read_only`. A pane held open
after its process exited rejects them with `exited`; its banner offers
**Restart (Enter)** and **Close (Esc)**. `list_panes` reports such a pane as
`"exited": {"exit_code": 7}`, with `null` while the status is pending.

### `ui_geometry`

A diagnostic snapshot for UI tests, in physical pixels and the same layout
that paints, takes pointer input and feeds accessibility. It reports geometry
and state, not content: no terminal cells, Search or Settings query, config
value, receipt path, or preview title, source, path or pixels (tab and pane
titlebar entries do carry their titles and cwd `path`). Reading it draws no
frame, so it never ends a layer blink or forces a repaint; a probe that needs a
frame must request one, as the resize probe does with its resize action.
Fields include:

- **Windows and panes:** surface and content rects, `fullscreen`, OS focus,
  `desktop.client_origin` and `desktop.frame_origin` (`{x, y}` in winit's
  desktop pixels, without and with decorations; null where the platform cannot
  tell; negative left of or above the primary display), renderer cell metrics,
  `text_presentation_face` (the monochrome face used for text-presentation
  codepoints the configured fonts lack, or null), each pane's rects, `focused`
  and `broadcast` role (`sending`, `receiving` or null), pane titlebars, the
  cursor and the resize overlay.
- **Tab bar:** segment, new-tab and `settings` rects (zero-sized when omitted),
  `header_height` and `header_title_rect` for two-row GNOME headers, each
  segment's `path`, `fitted_title` and painted `label` (`tab-format` around
  the fitted title, plus any recording notice), and tab-drag state.
- **Scrollback:** `scrollback_pills`, each scrolled-back pane's jump-to-bottom
  button (`pane`, `rect`, `state` of `rest`, `hovered` or `pressed`, and
  `hint`, the chord shown, with its `divider`, or null); and
  `kept_history_labels` ("Start of kept history", by `pane` and `rect`, with
  `counted` false where the count did not fit).
- **Modals:** `settings` (panel, sidebar, content and search rects, visible
  categories and rows with their label, description and chip rects, search
  focus and the focused result; `first_line` and `visible_lines` give the
  first visible row and the row count); `picker` (card and rows rects; each
  painted row's `index` counting headings, `option` skipping them, `rect`,
  `enabled` and `selected`); `context_menu` (`rect`, rows, its `anchor` point
  and, for a keyboard-opened menu, the cursor `line`, and `highlight`);
  `confirmation` (panel, heading and body rects, scroll, and each button's
  label, bounds, focus, hover, pressed and destructive state; rebinding
  confirmations name actions, never a SendText payload); and Search (bar and
  control rects, status, match and truncation flags, Wrap and the match
  modes).
- **Media:** `inline_cards` on screen (`pane`, `instance`, `rect`, `settled`,
  shelf `item` and the screen-reader `label`); `preview_overlay` (the centered
  viewer, its controls, focus, modal state and `presentation`: `pane`,
  `theater` or `fullscreen`), and `preview_lanes` (pane, rect, `expanded`,
  `strip` or `badge`, and for a lane with an item its `mode` (`rendered` or
  `source`), `canvas` (`theme`, `white`, `dark` or `checker`), `zoom` (relative to
  fit), `content` and `image` rects, `sharp` (where sharper pixels are drawn,
  or null), `edge` (the resize strip, or null), `keyboard` (`preview` or
  `terminal`) and named `controls`). Animated images report `animation`
  (`poster`, `loading`, `playing` or `paused`). Only the user can start or
  resume them. Video adds `transport`, `timeline`,
  `time_label`, `hovered_control` (lit only by the real pointer), `scrubbing`
  and `controls.scrubber`, and while a video plays, pauses or stops its
  `playback`: `state` (`playing`, `paused` or `stopped`), `position_ms`,
  `duration_ms`, whether a frame shows, and `sound` (`heard`, `muted`, or why
  there is none: `no_track`, `decoder_silent`, `unsupported`, `unavailable`,
  `off`; null until known). A pasted-media receipt reports its bounds and
  state.
- **Renderer counters:** `render_uploads` (frames presented, GPU buffer and
  texture writes, text and `chrome_prepares`, `mapped_uploads`, mapped writes
  and bytes; see [Render pass order](architecture/rendering.md#render-pass-order));
  `typed_echo`, counts for comparing builds while typing (`echoes`,
  `split_echoes`, `frames_presented`, `output_frames`, `intermediate_frames`,
  `late_superseded_frames`, `settled_echoes`, `settled_early`; see
  [Typed echo](architecture/terminal-core.md#typed-echo)); and `cursor_blink`
  (`gpu` or macOS `layer`, `layer_rect`, `phase_on`, `next_edge_ms`,
  `handoffs`, `exits`, `hides`, `exit_frame_us`, and the `fallback` reason;
  see [macOS cursor blink layer](architecture/rendering.md#macos-cursor-blink-layer)).

For Search automation, open the bar with `perform_action` `start_search`, type
with `dispatch_ui_key`, and read `ui_geometry`; this works even while tmux, an
editor or an agent CLI owns the pane. **Results limited** or
`visible_truncated = true` is not a final first/last/no-match answer, an exact
continuation still reads **Searching**, and **Pattern too complex** means a
valid pattern past the engine's budget. Screenshots and `read_cells` show
where highlights landed.

### Screenshots

`screenshot` saves a live PNG through the same offscreen readback as the UI's
screenshot action, so it does not need a compositor drawable. It needs
`agent-server = full` because it writes files. By default it captures the
focused pane; `full_window: true` captures the window, and all four of
`crop_x`, `crop_y`, `crop_width` and `crop_height` capture a window-relative
region (not with `pane` or `full_window`). When the OS reports that another
window covers Kettle, even the first screenshot shows overlays and tabs in
their final positions. Kettle refuses a minimized, hidden or not-yet-shown
window. Wayland cannot report that, so its request times out instead.
An explicit `path` must be a new file under an existing folder, and
Kettle never overwrites or follows an existing one; without `path`, the PNG goes
to Kettle's private diagnostics folder. The file is written owner-only and
appears complete or not at all. If publishing races a timeout, either no file
exists or Kettle reports the committed result; a later durability failure says
the file may exist and should be checked before retrying.

### Driving an interactive app

`send_keys` and `wait_for` make interactive programs scriptable without
sleeps. Editing a file in vim:

```sh
kettle ctl send_text  --text "vim notes.txt"
kettle ctl send_keys  --keys "enter"
kettle ctl wait_for   --json '{"quiet_ms":300,"timeout_ms":10000}'   # vim painted
kettle ctl send_keys  --keys "i"                                     # insert mode
kettle ctl wait_for   --text "-- INSERT --"
kettle ctl send_text  --text "hello from an agent"
kettle ctl send_keys  --keys "escape,:,w,q,enter"                    # save + quit
kettle ctl wait_for   --json '{"regex":"(?m)\\$$","quiet_ms":200,"timeout_ms":5000}'   # prompt is back
```

Over MCP, use `kettle_send_keys` and `kettle_wait_for`. Between steps,
`read_screen`'s `cursor` and `cursor_visible` show where input would land and
whether the app shows a cursor at all (vim's command line, fzf and less hide
it).

**Events** (after `subscribe`): `command_finished`, `pane_focus`, `title`,
`agent_attached`, `protocol_notification` (`{title, body}` from a pane's OSC 9
or OSC 777 notification, with control and bidi formatting characters removed
and whitespace collapsed, whether shown as a toast or a desktop notification),
`tab_moved` (`{from_window, to_window, tab}`), `ping` (idle keepalive) and
`lag` (a slow subscriber's queue overflowed).

### When an agent attaches a pane

A pane a control connection targets shows the `agent-badge` prefix (default
`"[agent] "`) in its titlebar, and an `agent_attached` event fires. Set
`agent-badge = ` (empty) to hide it, or to any glyph (`agent-badge = 🤖 `).

### Which pane is calling

Every pane starts with `KETTLE_PANE_ID` and `KETTLE_PID` in its environment, set
after your `env` entries. They are hints: a program can change them.

What Kettle believes is the process tree. A client's first request carries a
claim, `caller: {pid, start_token, pane_hint, pid_hint}`, where `start_token`
is the platform's process start instant as a decimal string (clock ticks since
boot on Linux, microseconds since the epoch on macOS, a creation `FILETIME` on
Windows). Kettle reads the connecting process from the kernel when it accepts
the connection and believes the claim only if pid and start match. It then
walks the caller's parents, at most 64, on the connection's thread; each must
be alive, readable, no younger than its child, and still its child's parent
after it is read. The caller is *verified* in a pane when that pane's own
child process, whose identity Kettle recorded at spawn, is one of those
ancestors; the nearest such pane wins.

`get_state` reports the result:

```json
"caller": {
  "verified": true,
  "reason": null,
  "pane": 7,
  "window": 2,
  "peer": {"pid": 4201, "start_token": "1791486593096067"},
  "hint": {"pane": 7, "window": 2}
}
```

An unverified caller has `pane` and `window` null and one fixed `reason`:
`missing_claim`, `invalid_claim`, `claim_changed`, `peer_unavailable`,
`claim_mismatch`, `peer_exited`, `peer_started_after_accept`,
`ancestor_unavailable`, `parent_younger_than_child`, `chain_changed`, `cycle`,
`depth_exceeded`, `deadline_exceeded`, `no_pane` or `unsupported`. `hint`
repeats the pane the caller's environment names, only when it names this
Kettle and one of its panes; it never verifies anyone.

The first nonblank frame fixes a connection's claim; a later request claiming
another process makes it unverified for good. `kettle ctl` and `kettle mcp`
send the claim automatically, and a client inherited across `fork()` refuses
to speak. A caller outside Kettle reads `no_pane`, and a daemonized,
reparented or `tmux`-hosted process is unverified. Linux and Windows name the
process that connected. macOS names the last process to use the socket before
Kettle accepts it, so a descriptor handed on before then binds to the process
that received it, which must then claim itself and run in the pane. A
descriptor handed on after acceptance cannot match the claim. Only `get_state`,
`show`, `agent_launch`, and `card_pickup` check their caller today.

### Finding the server

A client picks the server `--pid` names; else the
Kettle it runs inside, by matching its ancestors against registry entries; else
the one `KETTLE_PID` names; else the newest. A server chosen by pid or ancestry
is the only one tried, so a failure never lands a request in another Kettle.
The client checks that the kernel names the entry's pid at the other end, and
that the process is still the one the entry recorded, before it sends anything.

The registry directory comes from the environment, so each server also leaves
a `<pid>.alias.json` pointer where the OS keeps per-user runtime files
(`/run/user/<uid>` or the home directory on Unix, Local AppData on Windows),
and clients look there too. Tests set `KETTLE_TEST_OS_CTL_DIR` to stand in for
that location (see
[the account's control registry](testing/gates.md#the-accounts-control-registry)).
A quitting Kettle removes its entry, Unix socket and pointer before anything else,
including on macOS's ⌘Q and logout. A crashed or killed Kettle (`SIGTERM`
included, which the GUI does not handle) leaves them, so
each starting server removes, in the background, up to 256 pointers per
location whose server is gone, and stale `ctl-<pid>.sock` files, under the
registry lock and only when no live process owns them. Discovery ignores links,
unsafe permissions, mismatched pids and non-v1 records, and reads at most 1,024
registry entries from a walk of at most 8,192 directory entries.

### Showing media

On macOS and Linux, `show` puts an image, SVG, Mermaid diagram, Markdown document, PDF page or
video on the media shelf of the caller's pane. Markdown can include headings,
lists, tables, code blocks and embedded Mermaid diagrams. A video shows as its poster (the middle frame) and
plays only when the user plays it. `show` needs only Display, so
`agent-display` is enough; it grants no reads or mutations.

From a shell, `kettle show PATH`, or `kettle show` / `kettle show -` for bytes
on stdin; `--mermaid` renders either as Mermaid, `--page N` picks a PDF page
(from 1), `--title` and `--key` name and key the item, and `--inline` also
prints a card ([Inline cards](#inline-cards)). Stdin past what one request
carries (about 768 KiB encoded), or past 64 KiB of text with `--mermaid`, is
refused, never cut short. `kettle show` opens a file the way the media worker
will and sends its device and inode, so Kettle shows nothing the command could
not read itself.

`show` takes exactly one source, plus optional `title` (at most 4 KiB) and
`key` (1 to 256 bytes):

| Source | Rendered as |
|---|---|
| `svg`: SVG text, at most 2 MiB | SVG |
| `image_b64`: standard base64 bytes, at most 32 MiB decoded | whatever the media worker finds the bytes to be: raster, SVG, PDF, a Markdown document, or text that parses as a Mermaid diagram |
| `mermaid`: Mermaid text, at most 64 KiB | Mermaid |
| `path` + `dev` + `ino`: an absolute path (at most 4 KiB) and the device and inode the caller saw | whatever the worker finds in the file it opens, Mermaid with `kind: "mermaid"`, a Markdown diagram with `markdown_index`, or a PDF page with `page_index`. Kettle refuses another file at that path. |

The whole request must fit the 1 MiB request line, so larger media goes by
path. Kettle detects the format from the contents. Use `mermaid` or
`kind: "mermaid"` on a path to request Mermaid explicitly.

On a Markdown path, omit `markdown_index` for the default preview. Set it
to select a nonempty Mermaid fence in document order (0 to 31), even
when several diagrams fit on one page. On a PDF path, `page_index` selects
a page from 0. An index past the end gives `index_out_of_range`.
Requesting a diagram from a file without one or a PDF page from a
non-PDF gives `unsupported_media`.

PDF and paginated Markdown results add `page: {index, count}`.
A `markdown` result without `page` shows diagrams only. A `pane` param is
honored only for full control, for a caller Kettle cannot place.

**Where it goes.** To the pane whose own child process is the caller's nearest
ancestor, in any window: that item is *verified*. Otherwise to full control's
`pane`, or the pane the caller's environment names when `KETTLE_PID` names this
Kettle; those items are unverified, and the shelf names their sender by the
executable and pid the kernel reports, never by anything the sender says. For
`kettle show` and `kettle mcp`, the sender named is the program that ran them.
On macOS the shelf also names who signed that program, once macOS validates
the signature (`signed by Anthropic PBC (Q6L2SF6YDW)`, or `Apple`), and
otherwise says the identity is unavailable. Nothing else routes: not the
focused pane, and never another Kettle. `kettle show` finds its Kettle the same
strict way: the one it runs inside, else the one `KETTLE_PID` names, never the
newest.

**When it is answered.** After the item is on the shelf. One render runs at a
time, and up to three pushes wait, at most one per sender (a newer push
replaces its sender's waiting one). The user's own previews go first. A push
has 15 seconds from admission (`kettle show` waits 20): one that never started
is `busy`, one that ran out of time `render_failed` / `timeout`. Disconnecting,
or closing the pane, cancels a client's pushes. A file's key defaults to its
path, so showing it again replaces its item in place.

**The result** is `{pane, verified, window, item, kind, width, height,
warnings}`, `kind` being what the media turned out to be. When a hook session
asked for a card and none came, it adds `card_reason` (`untraced`,
`not_launched` or `pane_cannot`; an open string, see
[Why a card did not show](#why-a-card-did-not-show)). A video adds `video`:
`duration_ms`, its own `width` and `height`, `codec` (`h264`, `vp8` and so on,
or `unknown`), `fps_milli` when known, and `has_audio`. A file Kettle does not
draw (a document, archive or audio, one no decoder here reads, or one too
large) is not a failure: it goes on the shelf as `kind: "file"` with `width`
and `height` 0, and the result adds `file`: its `bytes` and the `reason`
(`unsupported_media`, `pdf_password_required`, `codec_unavailable` or
`too_large`). The card uses only file metadata. Open password-protected
PDFs in a PDF reader. Kettle never asks for the password.

**Failures** carry a fixed code, an optional fixed `reason` and wording that
names no path, source or identifier: `not_in_kettle_pane`, `busy`,
`bad_params`, `too_large`, `file_refused` (`not_found`, `permission`,
`not_regular`, `too_large`), `changed`, `unsupported_media`, `pdf_password_required`,
`index_out_of_range`, `unsupported_platform`,
`render_failed` (`timeout`, `resource`, `parse`),
`over_budget`, `restart_required` and `worker_unavailable`. `kettle show`
prints its own wording for each code and reason, never the reply's words, and
adds `not_in_kettle` when no Kettle it runs in has agent previews on.

**The shelf.** Each pane keeps its last eight items; a full shelf drops the
one least recently viewed, never the one on screen. Pixels come from one
process-wide 128 MiB preview account, apart from terminal images; when an item
does not fit, the least recently viewed item off screen loses its pixels but
keeps its details. A push never opens anything: the pane titlebar shows `▣N`
for unopened items, and the window title starts with `[new media: N]` while the
focused pane has some. The user opens them with `open_media_shelf` or by
clicking a card; [Media actions](CONFIG.md#keybind-grammar) describes the
viewer, the pinned lane and their keys.

The user can also preview a file a pane names without any agent: `preview_link`
labels image, SVG, Mermaid, Markdown, PDF and video files as quick select does,
and the right-click menu offers "Preview in Kettle" on a link to one. The file
opens in the configured preview presentation once it renders. The default
viewer owns keyboard input; choose Pin or set `media-open-mode = lane` to keep
the preview beside the terminal. An already open preview keeps its
presentation. Its sender reads "You opened this from the pane", and the shelf
report marks it `from_user`. A link from a remote pane is refused. tmux, screen
and zellij with a server on this computer count as local: there is no
additional confirmation before reading the selected local file. The user can
likewise render a diagram an agent printed (`render_clipboard_as_diagram` after
`/copy`, or `render_selection_as_diagram`).

**What a control client may do.** Only the user's own key press or click reads
a file, the clipboard or a selection for a preview: a control client may run
`preview_link` or drive the menus, but nothing it picks previews anything. Only
the user, or full control, opens an item. While the centered viewer is open, or
a lane holds the keyboard (`focus_preview`), `send_keys` and `send_text` to any
pane in that window answer `busy` and write nothing; use `dispatch_ui_key` for
viewer and lane keys (`escape` closes the viewer). `perform_action` takes
`preview_zoom_in`, `preview_zoom_out` and `preview_fit` for the focused pane's
lane. Kettle never rereads a file for a control request. When turning a page
requires a file read, use the page buttons or keyboard directly in Kettle.
A control client cannot start a video or silent preview (`video_play`,
`preview_play`) or seek one, and may mute a video (`video_mute`) but never
unmute it. With `video-preview-hover` on and motion allowed (`reduce-motion`),
only the real pointer resting on a lane loops its silent preview.
`kettle ctl send_mouse` clicks a card as a pointer does, and quick select
(`hint_mode`) labels cards too.

**Reports.** `list_panes` gives each pane's `media_shelf`: item, generation,
title, kind (the `show` result's word; both kinds of Markdown are `markdown`), size,
warnings, `verified`, `from_user`, the `sender` of an unverified item
(`executable`, `pid`, `signer`, null when unknown), and whether its pixels are
`held`, `released`, or `none` for a file shown as itself (which adds `file`).
`ui_geometry` reports the centered viewer as `preview_overlay` and pinned lanes
as `preview_lanes` (see [`ui_geometry`](#ui_geometry)).

**Decoders.** GIF, APNG and animated WebP are Kettle's own. On macOS, MP4 and
QuickTime go to AVFoundation first. Anything else needs the user's ffmpeg and
ffprobe, which Kettle finds only in `/opt/homebrew/bin`, `/usr/local/bin`,
`/usr/bin`, `/run/current-system/sw/bin` and the Nix profile, never through
`PATH`, and runs only when trusted (see [SECURITY.md](../SECURITY.md)). A video
no decoder reads shows as a file card whose lane suggests ffmpeg (`brew install
ffmpeg` on macOS, the system's packages on Linux); Kettle never installs it.
HEIC and AVIF photos use the platform's decoder in the confined worker:

| System | HEIC | AVIF |
|---|---|---|
| macOS (ImageIO) | yes | yes from macOS 13; before it, with ffmpeg 7.1 or later |
| Linux with ffmpeg 7.1 or later (Ubuntu 26.04's is 8.0) | yes | yes, with an AV1 decoder (`libdav1d` or `libaom`) |
| Linux with an older ffmpeg (Ubuntu 22.04 and 24.04) or none | file card | file card |

Multi-tile photos need FFmpeg 8.1 or later. FFmpeg 9 and later can show a
single tile that fills the picture when ffprobe can verify its geometry and
that no display transform applies; ImageIO also handles cropped and
transformed single tiles.

**Opening outside Kettle.** A card's right-click menu, and a lane's `↗`, hand
the item to one permitted app, from a private store deleted on exit, and only
while the item shown is still the same:

| Item | macOS | Linux | Store |
|---|---|---|---|
| Image | Preview | Loupe (`/usr/bin/loupe`), else Eye of GNOME (`/usr/bin/eog`) | a fresh PNG of the pixels shown; newest 32 copies, 128 MiB |
| Video | QuickTime Player (H.264, HEVC, MPEG-4, ProRes and Motion JPEG in MP4 or QuickTime) | mpv (`/usr/bin/mpv`) | a copy of the file, up to 4 GiB; 8 copies, 8 GiB; opens paused |
| PDF | Preview | Papers (`/usr/bin/papers`), else Evince (`/usr/bin/evince`) | a copy of the PDF whose bytes match what was shown; 8 copies, 512 MiB |
| File shown as itself | Show in Finder | Show in Folder, through `org.freedesktop.FileManager1`, only to Nautilus, Nemo, Caja, Dolphin or Thunar installed where only root may change it | none: the folder opens with the file selected |

Nothing a program prints opens another app.

## `kettle mcp` — MCP server

`kettle mcp` exposes the above as Model Context Protocol tools. For agent
previews you need not register anything: Kettle's Claude Code plugin and the
`codex` function `kettle agent-setup --print` prints start `kettle mcp
--display` for each session (see
[Kettle's Claude Code plugin](#kettles-claude-code-plugin) and
[Codex's launch function](#codexs-launch-function)). Register it yourself only
for another client, or for full control:

```sh
claude mcp add kettle -- kettle mcp
```

Or a project-scoped `.mcp.json`:

```json
{ "mcpServers": { "kettle": { "command": "kettle", "args": ["mcp"] } } }
```

**Tools.** `kettle_run` runs a headless one-shot and needs no running Kettle.
`kettle_list_panes`, `kettle_read_screen`, `kettle_read_cells`,
`kettle_ui_geometry`, `kettle_screenshot`, `kettle_send_text`,
`kettle_send_keys`, `kettle_dispatch_ui_key`, `kettle_send_mouse`,
`kettle_resize_window`, `kettle_perform_action`, `kettle_wait_for` and
`kettle_run_command` drive a running Kettle started with `--agent-server full`;
without a server they return an error naming `--agent-server`. `kettle_show`
and `kettle_video_frames` are described below. `kettle_run` accepts at most
512 columns and 512 rows (default 80 by 24).

`kettle mcp --self-test` checks the handshake, `tools/list` and one
`kettle_run` for CI. It exits nonzero if the PTY command cannot start,
fails or omits the expected output.

### Display only: `kettle mcp --display`

`kettle mcp --display` offers one tool, `kettle_show`, and nothing that reads
the screen, types, runs commands or drives Kettle. It needs agent previews,
never full control; the full server offers the same tool. Register it for a
client the plugin and the function do not cover:

```sh
claude mcp add kettle-display -- kettle mcp --display
```

`kettle_show` takes exactly one source, `mermaid` (at most 64 KiB) or an
absolute `path` (an image, SVG, Mermaid, Markdown, PDF or video file, at most
4 KiB), and optionally `page` for a PDF (from 1), `title` (at most 4 KiB) and
`key` (at most 256 bytes), none empty. Other bytes go through `kettle show -`.
The one-source rule is stated in the description and enforced by the server,
not the schema, because Claude Code drops a tool whose schema has a top-level
`oneOf`. Schema lengths count characters, so text of wide characters can pass
the schema and still be refused as `too_large` before anything is sent.

It finds its Kettle the strict way `kettle show` does and returns one plain
line plus status-only structured content (`status`, `delivery: "shelf"`,
`pane`, `window`, `item`, `verified`, `kind`, `width`, `height`, `warnings`,
`model_has_seen: false`), never the media. When a hook session asked for a
card and none came, it adds a sentence saying so and `card_reason` for the
known words; an unknown word is left out. Failures are `isError` results in
the fixed wording of [Showing media](#showing-media), with `status: "failed"`,
the fixed `code` and `reason` (Kettle's, or the client's own:
`stdin_unreadable`, `unknown_refusal`, `unknown_reply`) and `model_has_seen:
false`, and no path, source or card.

**Server instructions** depend on where the server runs. Inside a Kettle pane
(a Kettle serving previews or control that the server descends from or a live
`KETTLE_PID` names, or `TERM_PROGRAM=kettle`), they say to show media after
writing a Mermaid file or making an image the user should see, by absolute
path; to show a useful diagram in a reply by its `mermaid` source while keeping
it in the reply, but not trivial ones; to reuse `key`; that showing is not
seeing; to tell the user once and not retry when no card shows; and never to
change configuration or install software. In tmux inside a Kettle pane they
add that media goes to the pane tmux started from, unverified, or is refused.
Elsewhere they say not to call the tool. The full server says the same after
its own tools. On the 2026-07-28 revision, `server/discover` marks them
`cacheScope: "private"` and `ttlMs: 0`.

Harnesses show these differently. Claude Code shows the instructions and loads
the deferred tool through its tool search, so it shows files and diagrams
unasked; Kettle sets no `anthropic/alwaysLoad` because it is not needed. Codex
CLI defers MCP tools and shows its model neither instructions nor
descriptions, so Codex shows media when asked ("show it in Kettle", or naming
`kettle_show`).

### Inline cards

Kettle paints a clickable thumbnail over placeholder cells in the pane. It
uses a quarter of the pane's lines (three to eight) and preserves the item's
shape. The caption gives the kind, size and sanitized filename when available.
It omits the sender's title. As you turn pages, the thumbnail follows along
and the printed caption keeps the initial page number. Narrow captions
omit dimensions first to keep the filename and page in view. Windows has no
cards.

A card takes a primary press and its release before anything else in the
window except open dialogs and lanes, and opens its item when the release lands
on the same card. A card that has been where it is for less than half a second
lets presses through as ordinary input, so one that scrolls under the pointer
cannot take a click meant for text. Shift-click still selects text and the
wheel still scrolls. The pointer becomes a hand and the card is outlined when a
click would open it. The first card a user sees says "Click to open" along its
foot for ten seconds or until a card is opened; `ui-tips.json` beside the
config file records that it showed. Screen readers see each card as a button
named for its item's title, kind, size and sender.

**Claude Code.** When Kettle's own Claude Code plugin launched the server (with
the hidden `--claude-card-hook`) in an interactive session
(`CLAUDE_CODE_ENTRYPOINT=cli`), `kettle_show` also asks for a card under the
call, keyed by `_meta["claudecode/toolUseId"]`. The server must run in the pane
receiving the item. macOS validates Anthropic's signature and
`com.anthropic.claude-code`; Linux requires a
[checked launch](#linux-card-launches). A pane narrower than 61 columns gets no
card. The server keeps the card text for five seconds; the plugin's hook
collects it once through the hidden `kettle_card` tool (`{tool_use_id}`; the
model's own tool-use id is refused) and prints it under the call. The model's
result says only that the media shows below the call (`delivery: "card"`) and
that it has not seen it. `kettle ctl`, whose output a model may read, never
asks for a card.

**Codex.** When Kettle's Codex launch started the server (with the hidden
`--codex-card-hook`), `kettle_show` asks for a card keyed by `_meta.callId`.
macOS validates OpenAI's signature and the identifier `codex`; Linux requires a
checked launch. The launch's own hook collects the card through `kettle_card`,
which the server never lists but the launch enables, since Codex lets a hook
call only enabled tools; a call carrying the model's `_meta.callId`, or Claude
Code's id, is refused. Codex prints the card under the call after a
`↳ Hook ·` line, four columns in. Without a supported launch, the item goes to
the shelf and the result says so.

**Limits.** A pane holds at most 64 cards, a harness owns at most 32 and
registers at most four a second. A card retires when its harness exits, its
pane closes, or its item leaves the shelf or is replaced. If its text is
printed again, as a replayed transcript would, only the latest copy shows.
A card keeps no pixels alive, but an item whose card is on screen is not
released, nor dropped while another item can go.

**From your own tools.** Any program in a pane can print a card under its
output:

```sh
kettle show --inline plot.png
dot -Tsvg deps.dot | kettle show --inline -      # Graphviz's own layout, as SVG
python3 plot.py --svg | kettle show --inline -   # any tool that writes SVG
typst compile notes.typ && kettle show --inline notes.pdf   # a document's first page
```

The command prints a `kettle show` line, the placeholder rows four columns in,
and the caption. It does so only when it runs in the pane, writes straight to
the pane's own terminal (not a pipe, a file, `script` or `tmux`), runs in the
foreground, and no full-screen program owns the screen; Kettle checks this on
arrival and again after rendering. Otherwise the item goes to the shelf alone,
the result says why in `inline_refused` (`unverified`, `not_terminal`,
`background`, `alternate_screen`, `too_small`, `limit` or `unsupported`), and
the command notes it on stderr and still exits 0 (as it does against a Kettle
too old for cards). Such cards belong to the
pane's own child, so they outlive the script: a pane has at most 32 and
registers at most four a second, and they retire when the pane closes or the
item leaves the shelf.

### Reading video: `kettle_video_frames` and `kettle video-frames`

Frame extraction requires Kettle's media worker on macOS or Linux. Windows
Shell thumbnails are only for paste receipts. The full server offers
`kettle_video_frames`, which returns a video's or animation's
frames to the model; the display server, the Claude Code plugin and Codex's
launch never offer it, and nothing pre-approves it. It needs no Kettle window:
the server opens the file and decodes it in a media worker of its own.

Arguments: an absolute `path` (at most 4 KiB) and optionally `start_s` and
`end_s` (a window in seconds), `count` (1 to 16 frames, default 9), `at_s` (one
frame, not with a window or count), `max_edge` (the sheet's longer edge, up to
2,560 pixels, default 1,568; larger to read small text) and `select`, whose one
value is `"even"`.

The result is one JPEG contact sheet with each frame labeled by its time, then
one text index: the video's duration, size, codec, frame rate and audio, each
frame's time in reading order, how far a time may be from the instant it
stands for, and that the sheet is what was seen, not the whole video. Times
are the frames actually shown, except for streams without timestamps, where
the index gives the tolerance. There is no `structuredContent`: Codex hands
the model an image only from a result without it, and a literal `null` stops
Claude Code reading the index. The response fits the 768 KiB line: the JPEG
gets lower quality, then smaller, and a sheet that fits nowhere is
`too_large`; the index is never cut. Claude Code keeps returned images in
its own session files, as it does any tool's.

Failures are `isError` results with `status: "failed"` and the fixed `code`.
When a decoder is missing (`unsupported_container`, `codec_unavailable`,
`backend_unavailable`), the text says the user can install ffmpeg and the
model must not install software itself. `backend_unavailable` with reason
`sandbox` means Kettle could not confine its media worker here; nothing to
install helps, and the text says not to retry or ask the user to turn off
security. The full server's instructions say to use this tool to inspect
video, to narrow the window around the moment that matters, not to ask for
the same window twice, and never to run mpv or timg in a shell.

`kettle video-frames PATH -o OUT.jpg` does the same from a shell, inside the
caller's sandbox, with `--start`, `--end`, `--at`, `--count` and `--max-edge`.
It prints the index and exits 0 once the JPEG is written, else 1 with the
failure and any install hint on stderr. It
writes a private file and publishes it at the output name, never over the
video, and refuses a folder other users can change unless it is sticky. An
existing file at that name is replaced without a window where both are lost:
on Linux and macOS the names are swapped atomically, and the displaced file is
removed only if it is the one Kettle examined; a file that took the name
meanwhile is put back and the command fails. Where the filesystem cannot swap,
the old file is moved aside first, so a crash can leave it beside the output
under a name starting `.kettle-`. A filesystem with neither an exclusive
rename nor hard links is refused.

### Kettle's Claude Code plugin

`agent-display-claude-code` (Settings → Agents → Claude Code previews; off by
default, needs agent previews) gives Claude Code started in a new pane Kettle's
own plugin: the display server (this Kettle's absolute path with `mcp
--display --claude-card-hook`), a `PostToolUse` hook that prints its cards, and
a `PreToolUse` hook that allows `kettle_show` without a prompt, since it only
shows the user a file on this computer. Both hooks match only
`mcp__plugin_kettle_kettle__kettle_show`.

Kettle changes none of Claude Code's settings or plugin list. It writes the
plugin into its own data directory, named by the plugin's contents
(`~/Library/Application Support/kettle/agent-plugins/kettle-<hash>` on macOS,
`$XDG_DATA_HOME/kettle/agent-plugins/kettle-<hash>` or `~/.local/share/…`
elsewhere), and puts it first in the pane's `CLAUDE_CODE_PLUGIN_DIRS` (Claude
Code 2.1.280 and later). The pane keeps its other entries, except Kettle plugin
directories an outer Kettle or older version left. An install removes this
executable's plugins from the same or older versions and plugins whose program
is gone, but keeps another Kettle's and newer versions'.

Before each new pane, Kettle checks the directory without following links:
each part owned by you or root, nothing writable (modes `0500` and `0400`), no
extra entries, every file byte for byte what Kettle wrote. If a check fails,
the pane gets no plugin, Settings says why, and the next reload writes the
plugin again.

Claude Code refuses to start when its managed policy sets
`disableSideloadFlags` and `CLAUDE_CODE_PLUGIN_DIRS` names a directory, so
Kettle reads that policy where Claude Code does:

- `managed-settings.json` and the drop-ins in `managed-settings.d`, merged in
  Claude Code's order;
- the remote policy cached in the pane's Claude Code configuration directory
  (`CLAUDE_CONFIG_DIR`, else `.claude` in `HOME`);
- on macOS, the managed preferences, through `plutil`.

While any of these forbids plugins or cannot be read whole, or the
configuration directory cannot be placed (a relative `CLAUDE_CONFIG_DIR`, or no
home), new panes get no plugin. Kettle does not see policy from a helper
command or `--managed-settings`; if that forbids plugins, Claude Code says so
at start, and turning the setting off clears it.

Open panes keep what they started with; turning the setting or agent previews
off stops new panes getting the plugin. A Kettle running from a translocated
copy (a quarantined macOS app run from where it was downloaded) offers no
plugin, since its path does not last. To check it, `echo
$CLAUDE_CODE_PLUGIN_DIRS` in a new pane names Kettle's directory, and Claude
Code's `/plugin` and `/mcp` list `kettle`. To remove it, turn the setting off;
delete the leftover directory with `chmod -R u+w` and `rm -r`.

### `kettle` on a pane's `PATH`

`kettle show`, `kettle mcp` and `kettle agent-setup` run in a pane by name.
With `add-kettle-to-path = auto` (the default) on macOS and Linux, a new pane
whose `PATH`, after the configured `env`, has no executable `kettle` gets the
running Kettle's folder appended last, so a `kettle` you installed yourself
wins. A translocated copy's folder is never added: run Kettle from
`/Applications` first. An empty `PATH` is left alone, `off` leaves `PATH` as
configured, and a startup file that sets `PATH` outright still replaces it.

### Codex's launch function

Codex gets Kettle's display server one launch at a time, through a shell
function you add yourself. `kettle agent-setup --print` prints it for the shell
`SHELL` names, or `--shell bash`, `zsh` or `fish`, on macOS and Linux.
PowerShell drops a bare `--` before a function sees it, so it is not offered.

```sh
codex() {
  command '/Applications/kettle.app/Contents/MacOS/kettle' agent-setup --launch-codex -- "$@"
}
```

Review it, then add it to your shell's startup file; the palette's "Copy agent
setup commands" (`copy_agent_setup`) copies the same function. Kettle edits no
file and none of Codex's configuration, and the function evaluates nothing in
its arguments. In a Kettle pane, with Codex CLI 0.159
or a later 0.x, an interactive session (fresh, `codex resume` or `codex fork`)
then starts with, for that launch only:

- `--no-daemon`, since a session on Codex's shared background server would not
  get this launch's server;
- `-c mcp_servers.kettle=…`: this Kettle's `mcp --display`, forwarding
  `KETTLE_PANE_ID` and `KETTLE_PID`, with only `kettle_show` enabled and
  approved by name (`tools.kettle_show.approval_mode = "approve"`). It only puts
  media on the shelf, and Codex with approval policy `never` refuses any call
  that would ask.

With Codex CLI 0.162 or newer in 0.x, launches on macOS and Linux also add:

- `--codex-card-hook` and `kettle_card` among the enabled tools;
- a `PostToolUse` hook (`-c hooks.PostToolUse=…`) that calls `kettle_card`
  with the call's `${tool_use_id}` after each `kettle_show`, so the card prints
  under the call;
- `UserPromptSubmit` and `Stop` hooks through the hidden `kettle_agent_hook`.
  The prompt hook encourages relevant previews and offers a private session
  inbox for finished user-facing visuals. At turn end, if the agent did not
  show it, the stop hook shows at most one changed file from that inbox
  (checking 32 entries, regular visual files up to 32 MiB, at most 128 renders
  a session, and never retrying an unchanged failure). Repository assets,
  scratch files and test recordings are excluded; nothing watches the
  repository or reads the transcript.

Kettle's options go first or right after `resume` or `fork`, never after a
prompt or `--`, and `--no-daemon` is not added twice. Everything else runs
unchanged: other commands (`exec`, `queue`, `mcp` and the rest), help and
version, `--remote` and `--image`, options Kettle does not know, a separate
value that looks like an option (`--cd -x`; write `--cd=-x`), non-Unicode or
extra arguments, and Codex outside a Kettle pane or of an unknown version,
which it says.

Codex adds Kettle's hooks to yours and runs a new hook only after you trust
it, so the first launch opens Codex's "Hooks need review" screen ("Review
hooks" trusts Kettle's alone; "Trust all and continue" trusts every waiting
hook). Codex saves the choice, and the hooks stay the same across launches and
updates, so you are asked once per hook definition (the guidance hooks need
their own review even if you trusted the card hook); Kettle never trusts them
for you. Guidance helps a model choose a preview but cannot guarantee it. Until then, media goes to the shelf alone. Codex 0.159 through 0.161,
and launches that set `-c hooks…` themselves, also get the shelf alone; an
unsupported major version gets no Kettle options.

A session started this way does not show in `codex agents`. A translocated
Kettle refuses to print the function. `kettle agent-setup --status` reports
whether this shell reaches its Kettle and whether agent previews are on, what a
Codex launch would get, whether Kettle defines the function for you, and
whether this pane started with the Claude Code plugin or why not.
`--uninstall` prints how to remove the function. Both note that Codex and
Claude Code still write their own history and session files, and Claude Code
keeps data for a plugin it loads.

### agy's native plugin

Turn on **Agent previews** and **agy previews** (`agent-display-agy`), then
run:

```sh
kettle agent-setup --agent agy --print
kettle agent-setup --agent agy --install
kettle agent-setup --agent agy --status
```

`--print` shows the native install command; `--install` installs Kettle's
private, checked plugin through `agy plugin install` and refuses to replace an
existing plugin named `kettle`; `--status` reports whether agy previews are
available to the calling process. It needs agy 1.4.2 or newer within 1.x.
Start a new agy session in a Kettle pane afterwards. `--uninstall` prints how
to remove the plugin; `--shell` and `--form` do not apply to agy.

The plugin's `PreInvocation` guidance encourages relevant `kettle_show` calls.
On macOS, native writes or edits of visual files directly inside agy's
artifact directory, marked user-facing (missing or invalid metadata grants
nothing), also go to the media shelf. That
needs the nearest Google-signed agy ancestor to own the terminal's foreground
in a recognized interactive launch; print sessions, subcommands and unknown
options do not publish. Only regular visual files up to 32 MiB qualify, hook
input is capped at 1 MiB, and stable keys keep MCP and automatic delivery on
one shelf item. The display adapter also works on Linux; automatic delivery
needs macOS.

The adapter checks the running Kettle before every display and follows that
instance's profile or `--config`. agy's `PostToolUse` accepts no card output,
so items go to the shelf. To turn it off, turn off agy previews; to remove it,
run `agy plugin uninstall kettle`. Kettle leaves agy's authentication and other
plugins alone.

### Linux card launches

Linux cards need an explicit Kettle launch rather than a vendor signature.
Kettle holds the native executable, checks the running process and its parent,
and binds it to the pane's process generation; moving the tab keeps the
binding, and closing the agent or restarting the pane ends it. Codex's native
install and `npm install -g @openai/codex` are supported; files your own
private group may write (Ubuntu's default umask 002) count as yours; unknown
release lines, executable layouts and invocation forms get no card scope. Cards
support Codex 0.162 or newer within 0.x and native Claude Code 2.1.280 or newer
within 2.x; a new major version needs review. These minimums describe
compatibility, not vendor authenticity. A later client can still change
its hook output so no card appears, and then the item stays on the shelf
([test coverage](testing/live-ui-smokes.md)).

On Linux, Claude Code previews also offer a `claude` function in new zsh and
fish panes (for another shell, review `kettle agent-setup --print --agent
claude --shell bash`). It calls `kettle agent-setup --launch-claude`, which
gives card scope to launches that stay interactive in the pane with plugin
hooks on, with both stdin and stdout terminals. The flags it accepts match
Claude Code 2.1.316's `claude --help`:

- Switches: `--dangerously-skip-permissions`,
  `--allow-dangerously-skip-permissions`, `--ide`, `--chrome`, `--no-chrome`,
  `--disable-slash-commands`, `--ax-screen-reader`, `--brief`,
  `--exclude-dynamic-system-prompt-sections`, `--continue` (`-c`),
  `--fork-session` and `--verbose`.
- One value: `--model`, `--effort`, `--permission-mode`, `--agent`, `--agents`,
  `--name` (`-n`), `--session-id`, `--settings`, `--setting-sources`,
  `--system-prompt`, `--append-system-prompt`, `--plugin-dir`, `--plugin-url`,
  `--debug-file`, `--autocompact`, `--fallback-model`,
  `--system-prompt-snapshot` and `--remote-control-session-name-prefix`.
- Optional value: `--resume` (`-r`), `--debug` (`-d`), `--worktree` (`-w`),
  `--remote-control`, `--from-pr` and `--prompt-suggestions`. These take the
  next argument when it is empty, a lone `-`, or does not start with `-`.
- Several values: `--add-dir`, `--allowedTools` (`--allowed-tools`),
  `--disallowedTools` (`--disallowed-tools`), `--mcp-config`, `--tools`,
  `--betas` and `--file`. These need a value and take every following argument
  that does not start with `-`, so put `--` before a prompt after one:
  `claude --add-dir ../shared -- "explain this code"`.

As in Claude Code, an empty string or a lone `-` is a value. Print mode, help,
version, subcommands, unknown options, missing values, extra prompts and
non-Unicode arguments get no card scope. Neither do background, remote or tmux
forms (`--bg`, `--background`, `--cloud`, `--environment`, `--desktop`,
`--teleport`, `--tmux`), `--bare` and `--safe-mode` (they turn off plugin
hooks), or `--strict-mcp-config` (Claude Code then ignores Kettle's plugin
server, so `kettle_show` does not exist).

When an otherwise eligible launch gets no card scope, the launcher prints one
line on stderr before starting the agent (`Codex` instead of `Claude Code` when
Codex's card setup fails):

```text
kettle agent-setup: starting Claude Code without Kettle cards: ...; images and diagrams will go to the media shelf.
```

The reasons are fixed text:

- `Kettle does not know --<option>`, for a plain long option of at most 40
  characters of lower-case letters, digits and `-`;
- `Kettle does not know one of its options`, for other unknown options;
- `this launch turns off plugin hooks` (`--bare`, `--safe-mode`);
- `this launch ignores the MCP server Kettle's plugin provides`
  (`--strict-mcp-config`);
- `Kettle could not read its version`;
- `Kettle gives no cards to this version`;
- `Kettle could not check the executable it would start`;
- `Kettle's display server did not answer`;
- `Kettle declined the launch; check that agent previews and this agent's previews are on in Settings`.

Notices never include argument values, prompts, paths, versions, pids or
environment values, and the agent may redraw over the line. There is no notice
for launches that could not be interactive here (print mode, subcommands, help
or version, detached sessions, malformed arguments, an unknown option before
one of those, non-terminal runs), for a pane without the plugin, or for
plugins forbidden by policy. Codex prints its older "this Codex CLI is not one
Kettle knows" warning for an unreadable or unsupported version; Codex 0.159 to
0.161, launches with their own hooks, and a held executable that changed fall
back to the shelf without a notice. A non-terminal Codex launch on Linux skips
card setup but still gets the display server; on macOS, Codex's options do not
depend on terminal stdin and stdout.

The hook collects each card once through its own display connection with a
five-second permit. Neither the permit nor the card text reaches the model's
receipt, terminal diagnostics or screen reads, and launch housekeeping grants
no screen reading or input control.

### Launcher interface

The launcher is a stable interface for wrappers; both flags appear in `kettle
agent-setup --help`:

```sh
kettle agent-setup --launch-codex -- ARGS
kettle agent-setup --launch-claude -- ARGS
```

Arguments after `--` reach the agent unchanged, including empty and literal
`--` arguments. The environment passes through, so a wrapper can set
`CODEX_HOME` first. The exit status is the agent's, or 127 if it cannot start.
Use the absolute Kettle path the printed function names.

Outside a Kettle pane, the launcher just runs the agent, as it does for print
mode, help, version, subcommands other than Codex's `resume` and `fork`, and
forms it does not understand. The Claude Code card launcher is Linux-only; on
macOS `--launch-claude` runs Claude Code plainly, and its cards rely on the
plugin and signature checks.

### Wrapping your own claude or codex function

Kettle leaves your own function in place. Aliases and fish abbreviations are
not your own function: they expand before lookup and can still reach Kettle's.
A Codex wrapper ending in `command codex` bypasses the launcher, so Codex gets
no `kettle_show` at all. On Linux, a Claude Code wrapper ending in `command
claude` still gets `kettle_show` through the plugin, but items go to the shelf
alone. Sessions in Claude Code's background daemon cannot be traced to a pane
and stay shelf-only whatever the wrapper.

To keep a wrapper's environment and reach the launcher, print a form for your
startup files:

```sh
kettle agent-setup --print --agent codex --shell bash --form wrapper
kettle agent-setup --print --agent claude --shell zsh --form wrapper
```

The syntax is `--print --agent claude|codex [--shell bash|zsh|fish] --form
function|wrapper|entry`. Without `--shell`, the shell forms use `SHELL`.
`function` is the default. `wrapper` embeds the absolute Kettle path, marks
where account variables go, and calls the launcher when `KETTLE_PANE_ID` is set
and Kettle is executable, else the plain command. Source a form with the shell
`--shell` names. The bash and zsh forms keep an existing alias, which still
wins when you type its name; remove it, or type `\codex` or `\claude`.

For example, this bash or zsh wrapper takes a profile as its first argument.
Replace `/absolute/path/to/kettle` with the path in your printed wrapper and run
it as `prodex work [ARGS...]`:

```sh
prodex() {
  local profile="${1:?usage: prodex PROFILE [ARGS...]}"
  shift
  # Keep the account's environment on both the launcher and fallback.
  if [ -n "${KETTLE_PANE_ID-}" ] && [ -x '/absolute/path/to/kettle' ]; then
    CODEX_HOME="$HOME/.prodex/profiles/$profile" command '/absolute/path/to/kettle' agent-setup --launch-codex -- "$@"
  else
    CODEX_HOME="$HOME/.prodex/profiles/$profile" command codex "$@"
  fi
}
```

For a program that starts the agent itself, `--form entry` prints a POSIX sh
script instead. It needs no `--shell`, makes the same checks, and `exec`s the
launcher or the plain agent. The known user is ccx, through its
`realClaudePath` setting or `CAS_REAL_CLAUDE_PATH`; see the
[tested versions](testing/acceptance.md#ccx-entry-script) and try it
in a throwaway profile first. The script must be yours and not writable by
others. Named `claude` or `codex` it refuses to run (exit 2), since its
fallback could call itself, so never put it in a `PATH` folder under either
name:

```sh
mkdir -p "$HOME/.local/libexec/kettle-agent"
chmod 700 "$HOME/.local/libexec/kettle-agent"
kettle agent-setup --print --agent claude --form entry > "$HOME/.local/libexec/kettle-agent/claude-entry"
chmod 700 "$HOME/.local/libexec/kettle-agent/claude-entry"
CAS_REAL_CLAUDE_PATH="$HOME/.local/libexec/kettle-agent/claude-entry" ccx run
```

ccx also runs the script for version, authentication and print probes, which
take the plain fallback. Kettle's version check finds `claude` on `PATH`, so
keep the native Claude Code there and give ccx the script's absolute path.

#### Why a card did not show

| What you see | Cause | What to do |
|---|---|---|
| `Codex launch:` or `Claude Code launch:` says `your own ... function runs first` | Your function takes precedence | Review `--print --agent codex --form wrapper` or the Claude equivalent and route your wrapper through the launcher |
| Stderr says `Kettle does not know ...` | A Claude Code launch flag is unknown to Kettle | Check the supported flags above; use a supported interactive form or the shelf |
| A version, executable or display-server notice | The launch failed a version or executable check, could not reach the server, or was declined | Check `--status`, supported versions, the native installation, and both agent-preview settings; start a new pane after enabling them |
| A Claude Code background-daemon session stays shelf-only | The session cannot be traced to a pane | Keep the session interactive in the pane; no wrapper or launcher change fixes a daemon session |
| `card_reason: "untraced"`: "Kettle cannot tell which pane this session runs in." | The session runs in Claude Code's background daemon or cannot be traced to this pane | Restart the session in the pane in the foreground |
| `card_reason: "not_launched"`: "Kettle has no checked launch for this session, which usually means it did not start through Kettle's launcher." | The pane's own session has no checked launch on record: it bypassed the launcher, or its launch lapsed because the agent or its pane changed | Use the launcher or route your wrapper through it; see [Wrapping your own Claude or Codex function](#wrapping-your-own-claude-or-codex-function). Check `kettle agent-setup --status` |
| `card_reason: "pane_cannot"`: "the pane cannot hold one right now." | The launched session's pane cannot hold a card now, including a file card whose pickup became unavailable while its metadata was being read | Enlarge the pane, leave the full-screen program, or wait; restart the agent through Kettle's launcher if its pane changed |
| ccx starts Claude Code without cards | ccx starts the executable itself and bypasses shell functions | In a throwaway profile, use the entry script through `realClaudePath` or `CAS_REAL_CLAUDE_PATH`; keep native Claude on `PATH` and check the tested versions above |

### Kettle defines it for you

With `agent-display-codex` (Settings → Agents → Codex previews; off by default,
needs agent previews), the zsh or fish a new pane starts defines the `codex`
function itself. On Linux, Claude Code previews do the same for `claude`.

- **zsh:** Kettle writes a read-only `.zshenv` into its data directory
  (`~/Library/Application Support/kettle/agent-shell/codex-shell-<hash>` on
  macOS, `$XDG_DATA_HOME/kettle/agent-shell/` or
  `~/.local/share/kettle/agent-shell/` elsewhere), checks it before every new
  pane as it does the plugin, and points zsh at it by borrowing `ZDOTDIR`. The
  file restores `ZDOTDIR` exactly (set, empty or unset), runs your `.zshenv`
  from where zsh would have found it, and lets zsh read the rest of your
  startup files as always. Just before the first prompt it defines the
  function unless you have one. While your `.zshenv` runs, `$0` is its path.
- **fish:** Kettle starts it with `-C` and code that runs after your
  configuration and defines the function unless you have one. Nothing is
  borrowed.

Your startup files run once each, in their usual order, and a function of
yours, defined or autoloadable, wins. Only the shell a pane starts gets this:
your login shell, or a `zsh` or `fish` command with no arguments of its own.
Bash, shells given arguments and nested shells do not; add the printed
function there. In zsh the definition waits in `precmd_functions`, so a
`.zshrc` that replaces that list gets no function. A system `zshenv`
(`/etc/zshenv`, `/etc/zsh/zshenv`, or the `etc/zshenv` under zsh's prefix) runs
first; if its code names `ZDOTDIR` or the `RCS` option (comments aside),
Kettle leaves that zsh alone and `--status` names the file. Turning the setting
off applies to new panes; an open one keeps its function until it closes or
`unset -f codex` (`functions --erase codex` in fish).

`kettle agent-setup --status` reports this with `Codex launch:` and `Claude Code
launch:` lines. For Codex on either platform and Claude Code on Linux, with
`<name>` being `codex` or `claude`:

| State | Launch text |
|---|---|
| Kettle's function | `Kettle's <name> function starts it, through agent-setup --launch-<name>` |
| Your own command | `your own <name> function runs first; it gets cards only if it ends in Kettle's launcher` |
| Not checked | `not checked (only zsh and fish panes Kettle started are, and an alias is not); a function of your own gets cards only if it ends in Kettle's launcher` |

On macOS, Claude's own-function line says `your own claude function runs first;
macOS checks Claude's signature for cards`, and its unchecked line keeps the
`not checked` prefix with `macOS checks Claude's signature for cards`. The last
two Codex and Linux Claude lines append `; kettle agent-setup --print --agent
<name> --form wrapper prints one that ends in Kettle's launcher`. Codex's
`Delivery:` line for your own command says `none unless your own codex function
ends in Kettle's launcher (see Codex launch)`.

The start-up hook sets `KETTLE_OWN_CLAUDE` and `KETTLE_OWN_CODEX` for the
integrations offered: `0:<pid>` when Kettle defined the function, `1:<pid>`
when yours wins, with the defining shell's PID (`$$` in zsh, `$fish_pid` in
fish), or empty when zsh defined Kettle's function under an alias of that name
(whether the alias reaches it is unknown). These forgeable hints only choose
status text, never card admission, and status never prints them. Only an exact
value whose PID is the status command's parent shell counts; anything else
reads as not checked. New panes strip inherited values, and status does not
inspect function bodies.

### Protocol revisions

The server is **dual-era**. MCP 2026-07-28 removed the `initialize` handshake
from the protocol core: a client on that revision sends no handshake and
carries its version, identity and capabilities in every request's `_meta`, and
that revision scores a handshake-only server as failing. Kettle answers both
eras on one stdio process:

| the client opens with | kettle serves |
|---|---|
| `_meta["io.modelcontextprotocol/protocolVersion"]` | `2026-07-28`, statelessly — no handshake, results carry `resultType` and `serverInfo`, and `server/discover` and `tools/list` say how long a client may reuse them (`ttlMs`, `cacheScope`) |
| `initialize` | the negotiated legacy revision (`2025-11-25`, or `2025-06-18`) |
| `server/discover` | either — it is also the stdio probe a dual-era client uses to tell the two apart |

A modern request with a version Kettle does not speak is refused with
`UnsupportedProtocolVersion` (`-32022`) naming the versions it does. A legacy
`initialize` is never refused: 2025-11-25 requires the server to answer with
another version it supports. A legacy client must send `initialize`, wait for
the response, then send `notifications/initialized` before calling tools;
`ping` works during the handshake.

Tool calls run on four workers behind a 16-request queue. Unknown tools and
malformed `tools/call` envelopes return JSON-RPC `-32602`; a known tool's
failures are MCP tool errors. `notifications/cancelled` cancels a queued or
running request, stops a running `kettle_run` child or a server wait, and gets
no response, as MCP requires. Input is capped at 1 MiB per line, output at
768 KiB and tool text at 512 KiB (less where JSON escaping would pass the
cap). Stdout carries protocol messages only.

## Testing the agent features

The agent smokes need tools on a developer's machine or a live desktop, so most
are not CI gates. `scripts/check-agent-cli-smoke.sh` (`just agent-cli-smoke`;
`--self-test` runs only its resolver fixtures) checks `kettle exec` and `kettle
mcp --self-test`, then probes installed agent CLIs and editors through `kettle
exec`. `just agent-tui-smoke` drives a shell, installed agents, tmux and Neovim
in a real window; `KETTLE_AGENT_AUTH_SMOKE=1` adds real authenticated prompts.
[Live UI smokes](testing/live-ui-smokes.md) lists these and the other window
smokes, with what each proves; [Performance](PERFORMANCE.md) covers `just
linux-perf`.

## Security & threat model

- **Off by default.** No server, no socket and no registry entry unless you opt
  in with `agent-server` or `agent-display`.
- **Local and same-user.** The transport is a Unix domain socket (mode `0600`)
  or a Windows named pipe with an exact token-user owner and a protected DACL
  that refuses remote clients. Servers check the connecting process's
  credentials against the effective user, and clients check the server's before
  sending. There is **no TCP** at this layer.
- **Terminal-wide, not per-client.** Once enabled, every process of the same OS
  user gets the selected mode across all windows, with no prompt, pairing token
  or per-client grant. `read-only` lets such a process read terminal contents,
  pane and process metadata, UI geometry and events; `full` also lets it type,
  click, run actions and commands, resize windows and write screenshots. That
  matches the opt-in model, where same-user processes are trusted like Kettle
  itself. If that is too broad, leave the server off, use `read-only`, or run
  untrusted programs as another OS user. Distrusting same-user processes would
  need per-client consent, not another path or DACL check.
- **Capability split.** `read-only` cannot send input, run commands or write
  screenshots; only `full` can. Display-only cannot read the screen, geometry,
  state or events. One admission gate per connection checks every request's
  capability before any dispatch, parameter check or wait, and the App
  dispatches only admitted requests; drift-guard tests pin both.
- **Media lands only where its sender runs.** `show` routes by the caller's
  process ancestry, or for an unplaced caller by full control's pane or the
  caller's own environment, labeled unverified with the executable and pid the
  kernel names and, on macOS, the validated signer. Never the focused pane,
  never another Kettle, and a push never opens anything on screen.
- **Kettle's Claude Code plugin is opt-in and checked per pane.** It is offered
  only while `agent-display-claude-code` and agent previews are on, from a
  read-only directory checked before every new pane, and never while Claude
  Code's managed policy forbids plugins.
- **Audit.** Connection opens and closes and selected methods are logged; the
  log is not a complete audit. While the [session recorder](RECORDING.md)
  runs, each agent request other than an internal probe is marked in the
  `.cast` trace (`kettle:agent <method> conn=N`).

If you don't want any of this, do nothing — it stays off.
