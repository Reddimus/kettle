# Automation, MCP, and agent previews

Kettle supports AI coding agents (`Claude Code`, `Codex`, `agy`, and custom
tools) both interactively inside panes and programmatically through headless
execution or the local control server (off by default). Linux and macOS are
currently supported; Windows and WSL sections describe the final 3.3.0 Windows
line and retained conditional code.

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

The protocol, transport, discovery, and client live in the **`kettle-ctl`** crate
(UI-free). The GUI hosts the server side; `kettle ctl` and `kettle mcp` host the
client side. This split is deliberate: when the optional `kettle-muxd` session
daemon (see [MUX-SERVER-DESIGN.md](MUX-SERVER-DESIGN.md)) lands, it can re-host
the same server side without breaking any client — the discovery registry
already reserves a `kind` field (`"gui"` today, `"muxd"` later).

## `kettle exec` — headless one-shot

Run a command under a real PTY (full VT emulation) with no GPU and no window,
and stream its output to real stdout. Propagates the child's exit code (124 when
the complete `--timeout` deadline expires and teardown of the owned process
scope is verified, 74 when stdout delivery fails, 125 on an internal error or
unverified teardown).

On Unix a child killed by a signal reports the shell's `128 + signal`, so
`143` is SIGTERM, `137` is SIGKILL and `130` is SIGINT. Automation can therefore
tell a terminated command from one that ran `exit 1`.

```sh
kettle exec -- python -c "print(2+2)"           # → 4
kettle exec --strip-ansi -- ls --color=always   # plain text, escapes stripped
kettle exec --json -- some-tui                   # NDJSON: start/output/title/exit
kettle exec --timeout 5 -- slow-thing            # bounded teardown + exit 124
kettle exec --record run.cast -- make            # also save an asciicast trace
```

Output modes: raw (default, verbatim PTY bytes — includes a terminal's normal
control sequences), `--strip-ansi` (plain text, good for assertions), `--json`
(one JSON object per line).

The timeout also bounds trailing output after the child exits. If stdout is
still stalled at the deadline, Kettle abandons output the downstream consumer
cannot accept and returns 124 once owned-process teardown is verified. It then
warns on stderr that stdout was not fully delivered. When the consumer is still
reading, Kettle waits up to 250 ms for its last write, so `--json` output ends
with the exit event and no warning. A collected child status cannot turn
incomplete lossless PTY delivery into success. MCP cancellation takes precedence at every lifecycle stage and returns
130 when teardown is verified; either path returns 125 when it is not.
On Unix, SIGTERM and SIGINT received by `kettle exec` use that same cancellation
path instead of terminating Kettle before it can stop the command tree.

Kettle owns the PTY-created process group on macOS and the PTY-created session
on Linux. A Unix descendant that deliberately calls `setsid()` leaves that
boundary. On Linux, the `kettle exec` command line is a child subreaper: such a
descendant is reparented to Kettle when its own parent exits, so a timeout or
cancellation kills and reaps it too. Where the kernel refuses a subreaper or
has no per-thread child lists, such a timeout or cancellation reports 125,
since an escaped descendant could still be running. That ownership is the kernel's, not an
inference from ancestry or an open PTY descriptor, so it cannot reach an
unrelated same-user process. Normal completion preserves descendants that
deliberately left the PTY session, including detached daemons. Linux MCP runs each
command in its own supervising `kettle exec` child, located through
`current_exe()`; cancellation sends SIGTERM, with a five-second teardown grace
before SIGKILL and internal failure (125). The child enforces the command's
timeout; an outer timeout plus ten seconds bounds a wedged supervisor. Both
supervisor pipes are drained concurrently into bounded buffers. Server death
also requests supervisor cancellation, including during startup. macOS has no
subreaper and keeps the in-process MCP path, so its `setsid()` descendants can
still outlive a run. Windows retains its in-process Job Object containment.
When Kettle cannot verify the scope it owned was terminated, teardown reports
125 rather than a misleading success, 124 or 130.

A real stdout write or flush failure is different from deadline abandonment.
Kettle reports it on stderr, stops and reaps the owned process scope, and
returns 74 when that teardown is verified (125 otherwise); JSON mode cannot
promise a final exit event after its output sink has failed.
`--cwd DIR` validates an explicit directory before PTY creation and never falls
back to HOME: a missing path or regular file returns 125 without spawning the
command. Omitting `--cwd` runs the command in Kettle's current directory, and
MCP `kettle_run` without a `cwd` runs it in the MCP server's. If that directory
no longer exists, the run returns 125 without spawning the command rather than
falling back to HOME.

On Windows, if a verified managed update is already staged but another Kettle
window still holds the installed image, every argument-bearing invocation exits
75 after stating that no requested work ran. Retry it after the windows close.
A bare GUI launch may exit zero after handing the update to the helper.

`--record PATH` is output-only and uses the same private asciicast writer as
the developer GUI recorder. Kettle acquires the file's exclusive lock and
rejects links/non-regular targets before it creates the PTY; failure exits 125
without running the command. Capture stops at a complete event boundary before
512 MiB. Events cross a bounded persistence queue; overload or a later
write/flush failure stops capture, reports the incomplete trace on stderr, and
does not kill a child that is already running. Normal completion flushes and
joins the worker within a two-second bound. Timeout and cancellation use the
same recorder grace after stopping the process scope, adding up to two seconds
to teardown. A healthy writer closes and unlocks the cast before returning;
a writer that fails or misses the grace reports an incomplete trace and is
detached. Joins only occur after the worker has exited.

### ConPTY caveats (Windows)

On Windows the child runs under a ConPTY (pseudoconsole). Four consequences:

- **Raw mode includes ConPTY's startup handshake** (`ESC[6n`, mode-set
  sequences) and is a *re-rendered* screen, not byte-verbatim. For assertions
  use `--strip-ansi` (or the MCP `kettle_run` tool, which strips by default).
- **A command that exits in well under ~50 ms** can have its output collapsed by
  ConPTY's screen-differ before kettle ever sees it. `kettle exec` adds a short
  settle-drain to mitigate this, but a near-instant command may still under-emit.
- **ConPTY can keep its output handle open after the child and final repaint are
  gone.** A bounded quiet window therefore starts an asynchronous pseudoconsole
  close while the reader remains live, but only after the command's Job Object
  has no live descendant. A same-console descendant may still emit after its
  direct parent exits, and closing ConPTY first would terminate it and truncate
  that tail. Quiet does not complete the command.
  Completion waits for the resulting real EOF and reader-channel disconnect.
  Source status, generation, and pending work are one atomic snapshot, so a
  read racing the quiet check either postpones the close or is drained before
  the disconnect. A stuck close fails explicitly after five seconds.
- **Timeout containment is established before user code runs.** The ConPTY
  backend creates the process suspended, assigns it to a kill-on-close Job
  Object, and only then resumes its primary thread. Immediate descendants
  therefore inherit the job instead of racing a later attachment. Process-handle
  signalling, not the ambiguous `STILL_ACTIVE` number, determines liveness, so
  exit code 259 propagates normally.

### Stdin forwarding

On Unix and WSL, when `kettle exec` is launched with piped or redirected stdin,
it forwards that input to the child PTY:

```sh
printf 'hello\n' | kettle exec --strip-ansi -- sh -c 'read x; echo "got:$x"'
```

Interactive terminal stdin is not stolen from the user, and `/dev/null` stays
closed rather than being treated as useful input. On pipe EOF, Kettle reads the
child PTY's live Unix `termios` state. In canonical mode it sends that PTY's
configured VEOF character once for empty or line-terminated input, or twice
when the forwarded stream ends with an unterminated record (the first completes
that record; the second returns zero from the next read), while retaining the
bidirectional master used for DA, DSR, Kitty, and other terminal replies.
Each VEOF byte is a separate nonblocking, lowest-priority writer step, so a
full canonical buffer cannot trap the arbiter ahead of a later terminal reply.
Boundary detection applies the live `IGNCR`, `ICRNL`, and `INLCR` mappings and
the enabled VEOL/VEOL2 characters rather than assuming default CR/LF settings.
It also models the host line discipline's VWERASE behavior: Linux N_TTY word
classes differ from BSD simple and `ALTWERASE` modes. `EXTPROC` bypasses normal
canonical editing, so Kettle never injects VEOF while it is active and treats
pending input across an `EXTPROC` transition as ambiguous.
The incremental canonical-record tracker retains at most 64 KiB. An oversized
unterminated record is conservatively treated as nonempty (two VEOF
characters), while an ambiguous live `termios` transition or trailing VLNEXT
fails explicitly instead of guessing.

A Unix PTY has no independently closable input half. If the child has selected
noncanonical/raw or `EXTPROC` input, or its VEOF is disabled or cannot be
inspected, Kettle
therefore keeps the PTY open and prints an explicit diagnostic instead of
closing the shared master or guessing an input byte. Raw-mode applications
must use their own protocol delimiter or `--timeout`.

Headless `kettle exec` has no clipboard sink, so its DA1 reply omits extension
`52` and OSC 52 writes are not advertised. OSC 52 reads receive an empty reply
rather than exposing the host clipboard. All protocol replies use a dedicated
writer arbiter with a bounded 64-message priority queue, even when stdin is not
forwarded. A child that floods queries without reading replies therefore fails
closed with exit 125 instead of blocking timeout or cancellation. The semantic
VT-event queue is independently bounded at 1024 events. State events (bells,
titles, cursor blinking, OSC 52 writes, exit) are latched rather than queued,
the newest kept, and a reply that finds the queue full is dropped, so a flood
of state events cannot fail the command. Reply admission
and each incremental Unix VEOF attempt are ordered by a short nonblocking gate,
so an admitted terminal reply cannot be overtaken by a stale EOF decision. A
query generated only after the kernel accepted a VEOF cannot retroactively
overtake that byte.

Native Windows ConPTY forwards piped bytes too, so delimiter-driven commands
(`read`, a line-oriented parser, a known byte count) work normally. ConPTY has
no safe portable input half-close, however: when the parent pipe reaches EOF,
Kettle keeps conin alive to preserve the child and terminal-reply channel
instead of forcing `STATUS_CONTROL_C_EXIT`. A Windows child that waits for EOF
must use its own delimiter or `--timeout`. WSL uses the Unix canonical-EOF path
above. The MCP `kettle_run` tool still gives the child no stdin by design; use
`kettle exec` directly for stdin-driven one-shot commands.

Kettle configures only its own ConPTY input-pipe writer for `PIPE_NOWAIT` and
advances it in at most 1 KiB steps. The separate synchronous handle passed to
`CreatePseudoConsole` remains unchanged. A child that stops reading input can
therefore return zero progress to the bounded priority writer instead of
parking it inside a kernel write; protocol replies, timeout, cancellation, and
pane shutdown remain observable under backpressure.

## Control server + `kettle ctl`

The read-only `ui_geometry` diagnostic includes `desktop.client_origin` and
`desktop.frame_origin` as `{x, y}` positions in winit's physical desktop pixels.
Each is `null` if the platform cannot report it (including compositor-owned
positioning). Client origin excludes native window decorations; frame origin
includes them. Negative coordinates are valid on monitors left of or above
the primary display. Use the reported scale factor when converting screenshot
or logical coordinates, and sample each target window independently.

`ui_geometry.scrollback_pills` lists each scrolled-back pane's jump-to-bottom
button: its `pane`, the `rect` that is painted, hit and given to AccessKit, its
`state` (`rest`, `hovered` or `pressed`; only the physical pointer hovers it),
and `hint`, the chord shown after the count with the `divider` rule before it,
or `null` when no key is bound or the pane is too narrow. The button acts on
the release of a primary press over it. `ui_geometry.kept_history_labels`
lists each "Start of kept history" label by `pane` and `rect`, with `counted`
false where the pane had no room for the line count. Both carry geometry and
the keymap's chord only, never terminal text.

When Settings is open, `ui_geometry.settings` reports the panel, optional
sidebar, content and search rectangles, visible category rectangles, and each
visible row's index, row, label, description and chip rectangles. It also
reports search focus and the focused result index. The legacy `first_line`
and `visible_lines` keys now describe the first visible result row and visible
row count. These bounds use the same layout as rendering and mouse input;
queries and config values are omitted.

When a picker is open, `ui_geometry.picker` reports its card and rows
rectangles and each fully painted row's `index`, `option`, `rect`, `enabled`
and `selected`, without labels. The empty command palette lists its commands
under group headings (Tabs, Splits, Panes, …). Headings are rows of the card,
but `rows` leaves them out. `index` is the row's place in the card, headings
counted, so the empty palette's first command has `index` 1; `option` is the
command's place with headings skipped, the index selection, Enter and the
accessibility tree use, so that command has `option` 0. A typed query shows no
headings, so there the two are equal.

When a context menu is open, `ui_geometry.context_menu` reports its panel as
`rect` and, as `anchor`, what the panel was placed around: the point `x`, `y`
it was opened at (a right-click's pointer), and for a menu opened from the
keyboard the text cursor's line as `line` (`top`, `bottom`), `null` otherwise.
The panel opens below the anchor or flips above it, so the two differ. Its
`highlight` is `null` while no row is lit.

When a confirmation is open, `ui_geometry.confirmation` reports its centered
panel, heading, and body rectangles; scroll offset and limit; and each button's
label, bounds, focus, hover, pressed, and destructive state. It is null otherwise.
These bounds come from the layout used for painting, pointer input, and
accessibility. Rebinding confirmations use friendly action names and never
include the payload of a SendText action.

Video viewer geometry also reports `transport`, `timeline`, and `time_label`
rectangles, plus `hovered_control` and `scrubbing`. A lane's `hovered_control`
names the button the physical pointer lights, a header button or a player's,
and is null when none is lit. `timeline` describes the
painted row; `time_label` includes the initial duration before playback, and
`controls.scrubber` is present once seeking is available. All rectangles are
physical pixels and use the same display scale as pointer and accessibility
targets.

The control server lets another process inspect and drive a *running* kettle
window. It is **off by default**; enable it per launch or in config:

```sh
kettle --agent-server full        # this launch only
# or in ~/.config/kettle/config (or %APPDATA%\kettle\config on Windows):
#   agent-server = full
```

Modes: `off` (no server), `read-only` (read the screen / list panes / subscribe),
`full` (also send text + run commands).

### Control and display policy

Two settings decide what a client may do. `agent-server` grants control;
`agent-display` (Settings → Agents → Agent previews) lets agents show media
without granting control. Every method declares one capability:

| Capability | Allowed when | Methods today |
|---|---|---|
| Read | `agent-server` is `read-only` or `full` | `get_state`, `list_tabs`, `list_panes`, `read_screen`, `read_cells`, `ui_geometry`, `subscribe`, `wait_for` |
| Mutate | `agent-server = full` | `screenshot`, `send_text`, `send_keys`, `dispatch_ui_key`, `dispatch_keybind`, `send_mouse`, `resize_window`, `perform_action`, `run_command` |
| Display | `agent-server = full`, or `agent-display` on | `show` |

The server runs when either setting allows something, so the six
combinations behave like this:

| `agent-server` | `agent-display` | Read | Mutate | Display | Server |
|---|---|---|---|---|---|
| `off` | off | no | no | no | none: no socket, no registry entry |
| `off` | on | no | no | yes | display only |
| `read-only` | off | yes | no | no | yes |
| `read-only` | on | yes | no | yes | yes |
| `full` | off | yes | yes | yes | yes |
| `full` | on | yes | yes | yes | yes |

Each connection thread admits a request before anything else happens for it:
it checks the method's capability first, then the parameter shape every method
shares, and only then routes the request to the App or to `wait_for`. A refused
request does no work, so a display-only client learns nothing from parameter
errors and cannot start a wait. `wait_for`'s screen probes carry only the wait's
own Read permission. A refused `subscribe` leaves the connection answering
requests. The refusals are fixed texts:

| Code | Message |
|---|---|
| `display_only` | This display-only connection cannot read terminal contents or geometry. |
| `read_only` | This connection cannot perform control mutations. |
| `display_disabled` | Kettle previews are off or Kettle is not running. The user can turn on Agent previews in Kettle Settings; display enables immediately. Claude integration needs a new pane/session. Do not change configuration or retry. |

`--agent-server MODE` and `--agent-display on|off` override the config for one
launch, in either order. `--agent-server off` alone also turns display off;
pair it with `--agent-display on` for a display-only launch. `agent-server`
applies at launch only. Turning display on, in Settings or the config file,
applies at once, including for connections already open, and starts the server
if none runs; a launch flag keeps its precedence over a reload. Turning display
off applies at the next launch. `get_state` reports the policy in force as
`policy: {server, display}`, beside the original `mode` field.

### Showing media

`show` sends an image, SVG, Mermaid diagram, Markdown diagram gallery (a
Markdown file's Mermaid diagrams, paged in the lane) or video (its poster,
the middle frame, with what the video is; it plays in the lane only when the
user plays it) to the media shelf
of the pane its caller runs in. It needs only Display, so `agent-display` is enough; it grants no reads
or mutations, and a display-only client learns nothing about the screen from
it. `kettle show PATH` and `kettle show` (or `kettle show -`, bytes on
stdin) send it from a shell; `--mermaid` renders either as a Mermaid diagram.
Stdin is refused, never cut short, past what one request carries once
encoded (about 768 KiB), or past 64 KiB of UTF-8 text with `--mermaid`; a
path longer than 4 KiB is refused before anything looks for it, and the
whole request, escapes and base64 included, is measured as a client frames
it before it is sent. It attests a file by opening it as the media worker
will (read-only, without waiting on a named pipe, never as a controlling
terminal) and sends the device and inode of what it opened, so Kettle shows
nothing the command could not read itself: a file it may look up but not
read is refused with `permission`.

Params take exactly one source, plus optional `title` (at most 4 KiB) and
`key` (1 to 256 bytes):

| Source | Rendered as |
|---|---|
| `svg`: SVG text, at most 2 MiB | SVG |
| `image_b64`: standard base64 bytes, at most 32 MiB decoded | whatever the media worker finds the bytes to be: raster, SVG, PDF, a Markdown gallery, or text that parses as a Mermaid diagram |
| `mermaid`: Mermaid text, at most 64 KiB | Mermaid |
| `path` + `dev` + `ino`: an absolute path (at most 4 KiB) and the device and inode the caller saw | whatever the worker finds in the file it opens, Mermaid with `kind: "mermaid"`, with `markdown_index` that page of its Markdown gallery, or with `page_index` that page of a PDF; another file at that path is refused |

The whole request still fits the 1 MiB request line, so larger media goes by
path. The file's name decides nothing; only the `mermaid` source, or
`kind: "mermaid"` on a path, has the media rendered as Mermaid rather than
as what its bytes turn out to be. `markdown_index`, from 0 to 31, opens a
file's Markdown gallery at that page rather than its first; a number past 31
is `index_out_of_range`, as is one past the file's last page, and only a
path, never one said to be Mermaid, takes it. `page_index`, from 0, shows
that page of a PDF; a file that is no PDF is `unsupported_media`, a page past
its last `index_out_of_range`, and it takes neither `markdown_index` nor
`kind: "mermaid"`. A PDF's result adds `page`: `{index, count}`, the page
shown from 0 and the document's page count, and its card caption says which
page of how many. `kettle show --page N` and the MCP tool's `page` count from
1.
A `pane` param is honored only for full control, for a caller Kettle cannot
place. A malformed `show` is answered on its connection thread and never
reaches the App.

**Where it goes.** The pane whose own child process is the caller's nearest
ancestor, in any window: that item is verified. Otherwise full control's
`pane`, or the pane the caller's environment names when `KETTLE_PID` names
this Kettle; those items are unverified, and the shelf names their sender by
the executable and pid the kernel reports for it, never by anything the
sender says. For `kettle show` and `kettle mcp`, which only carry another
program's request, the sender named is the program that ran them. On macOS
the shelf also names who signed that program's code, once macOS validates
the running code as signed with a certificate Apple issued (`signed by
Anthropic PBC (Q6L2SF6YDW)`, or `Apple` for its own); otherwise it says the
signing identity is unavailable. Nothing else routes: not the focused pane, and never another
Kettle. `kettle show` finds its Kettle the same strict way: the one it runs
inside, else the one `KETTLE_PID` names (when that entry records its start
time), and never the newest running one.

**When it is answered.** After the item is on the shelf, never on
admission. One render runs at a time; up to three pushes wait behind it,
each sender (a verified pane, or else the sending process) with at most one:
a newer push takes the place of its sender's waiting one. What the user
asks to preview waits apart from them and goes first. A push has 15
seconds from admission, queueing included; `kettle show` waits 20. A push
that never started is `busy`; one that ran out of time is
`render_failed` / `timeout`. A client that disconnects cancels its pushes, and
so does closing their pane. A file's key defaults to its path, so showing a
file again replaces its item in place, keeping the item id.

The result is `{pane, verified, window, item, kind, width, height, warnings}`,
`kind` being what the media turned out to be. Only when a hook session asked
for a card and none came, the result adds `card_reason`: `untraced`,
`not_launched` or `pane_cannot`. It is absent otherwise. This is an open
string so older clients can accept future words; see
[Why a card did not show](#why-a-card-did-not-show).
A video (`kind: "video"`) is shown as its poster, the middle frame fitted
to the lane, whose size
`width` and `height` give; its result adds `video` with what the video is:
`duration_ms`, its own `width` and `height` as shown, Kettle's name for the
`codec` (`h264`, `vp8` and so on, or `unknown`), `fps_milli` when the stream
says, and `has_audio`. A file shown by its path that Kettle does not draw (a
kind it draws no file of, such as a document, an archive or audio; one no
decoder on this system reads; or one larger than it draws) is not a failure:
it goes on the shelf as itself, `kind: "file"` with `width` and `height` 0,
and the result adds `file`: its `bytes` and the `reason` nothing was drawn
(`unsupported_media`; `codec_unavailable`, which covers a container or a
codec no decoder here reads and no decoder at all; or `too_large`). Kettle reads only
its metadata, from a file it opens itself, and only while that is the file
named. Its card shows a page Kettle draws, captioned with the file's name
and size; its lane says why nothing was drawn. A broken file is still
`render_failed`, a changed one `changed`, and bytes a request carried that
Kettle does not draw are still `unsupported_media`. Failures carry the fixed code,
an optional fixed `reason` and wording that names no path, source or
identifier: `not_in_kettle_pane`, `busy`, `bad_params`, `too_large`,
`file_refused` (`not_found`, `permission`, `not_regular`, `too_large`),
`changed`, `unsupported_media`, `unsupported_platform`, `render_failed`
(`timeout`, `resource`, `parse`), `over_budget`, `restart_required` and
`worker_unavailable`. `kettle show` prints the same wording, by the code and
reason alone: it never repeats the words a reply carries, and says so in
its own words when a code or reason is one it does not know. It adds
`not_in_kettle` when no Kettle it runs in has agent previews on.

**The shelf.** Each pane keeps its last eight items, newest first; a full
shelf drops the item least recently viewed, never the one on screen. Pixels
are charged to one process-wide preview account (128 MiB), apart from
terminal images; when a new item does not fit, the pixels of the least
recently viewed item not on screen go, and its details stay. A push never
opens anything on screen: a pane titlebar marks unopened items as `▣N`, and
the window title starts with `[new media: N]` while the focused pane has
some. The user opens them with `open_media_shelf` (the palette's "Open media
shelf"). The default viewer centers within 90% of the owning split, without
resizing its terminal. It owns window input: Tab selects controls, Enter
activates, and Esc or a primary backdrop click closes it. The click is
consumed. Video waits for Play. **Pin** (or P) moves the same item, view and
playback into a lane; `media-open-mode = lane` opens there directly.

Right-click a preview (or press Shift+F10 while it has focus) for copy, zoom,
page, playback and presentation options. Copy takes the displayed image,
video frame or document page; GIFs copy as still images. **Copy source** copies
cached diagram or SVG text without changing the view. Esc dismisses the menu
without closing the preview.

The pinned lane takes about 40% of its pane and resizes the terminal; keys
still go to the terminal unless the user focuses the lane.
The lane shows one item fitted, with still images never enlarged past their pixels, on white for
SVG and a checkerboard for raster, with its title, kind, size and sender,
and `‹ ›` to browse, `▾` to collapse the lane to a strip and `×` to
close it. Where this platform permits an image viewer and the item still
holds its pixels, the header also has `↗`, which opens it there (Preview on
macOS, Loupe or Eye of GNOME on Linux), the same hand-off as a card menu's row. A
video's `↗` opens a private copy of its file in the permitted video player
instead (QuickTime Player on macOS, mpv on Linux), its poster's pixels held
or not, and a PDF's a private copy of the PDF in the permitted document
viewer (Preview on macOS, Papers or Evince on Linux), never a picture of its
page. The
terminal keeps at least 20 columns and 5 rows: with less room the lane is
the strip, along the pane's bottom whichever side it opened on, in whole
terminal rows tall enough for 24-point buttons (one row where the terminal
would lose its 5 rows to that); opening one
in a pane too small even for that shows a notice and leaves the item unseen,
and a lane that loses its room later waits as the titlebar's shelf badge. Each pane
has its own lane; `ui_geometry` reports the centered viewer as
`preview_overlay` (or null), with the same panel metadata below plus its
focused control and modal state. Pinned previews remain `preview_lanes` (pane,
rectangle and `expanded`, `strip` or `badge`, and for a lane with an item
its `mode` (`rendered` or `source`), `canvas` (`theme`, `white` or
`checker`), `zoom` (relative to the item's fit), `content` and `image` (the
content area's rectangle and where the item is drawn in it, past it when
zoomed in), `sharp` (where sharper pixels for the part in view are drawn,
or null), `edge` (the strip a drag resizes an expanded lane by, or null),
`keyboard` (`preview` while the lane holds the keyboard, else `terminal`)
and `controls`, each shown control's rectangle by name; never a
title, source, path or pixel). An SVG's or a diagram's lane can show the
source it was rendered from (`≡`), put the picture on another background
(`◐`; a diagram is rendered again for it, from the same source), copy the
picture or the source (`⧉`), and read an item's file again (`↻`), which
replaces the item in place, keeping its key and title, as one the user
opened. A rendered item zooms (`−`, `+`, back to its fit with `⤢`, or a
pinch or Cmd/Ctrl+wheel at the pointer) and pans (the wheel or a drag);
`perform_action` takes `preview_zoom_in`, `preview_zoom_out` and
`preview_fit` for the focused pane's lane. While the user has given a lane
the keyboard (`focus_preview`; `preview_lanes` reports `keyboard` as
`preview`), `send_keys` and `send_text` to any pane in that window answer
`busy` and write nothing, and `dispatch_ui_key` drives the lane's keys
(modal `preview`). A zoomed item sharpens once its
view settles, but a view a control client changed last reads no file for
it. A control client may press these like any control, but no file is
read again while Kettle handles a control request.
The user can also preview a Mermaid diagram an agent printed:
`render_clipboard_as_diagram` after `/copy`, or `render_selection_as_diagram`
on the selected reply, with what the agent's UI added and wrapped taken back
off. A control client cannot trigger either: they read the clipboard or a
selection only on the user's own key press or click, and a menu a control
client opens does not look at them to offer its rows.
The user can also preview an image, SVG, Mermaid, Markdown, PDF or video file a
pane names without any agent (a Markdown file's Mermaid diagrams are a gallery,
and a PDF's pages, paged with `‹` and `›`): `preview_link` (the palette's
"Preview a file in Kettle") labels such files in the focused pane as quick select does, and the
right-click menu offers "Preview in Kettle" on a link to one. The file
opens in the configured preview presentation once it renders. The default
viewer owns keyboard input; choose Pin or set `media-open-mode = lane` to keep
the preview beside the terminal. An already open preview keeps its presentation.
Its sender reads "You opened
this from the pane", and the shelf report marks it `from_user`. A link from
a remote pane is refused. tmux, screen and zellij with a server on this
computer count as local: there is no additional confirmation before reading
the selected local file. When a preview cannot be had, a notification says
why. Only the user's own key press or click starts such a read: a
control client may run `preview_link` or drive the menus, but a pick or
menu row it sends previews nothing.
A Mermaid diagram an agent shows gets a card like an image, with its
rendered poster, whether it came as source or as a file; when the lane
draws it again on another background, the card shows that too.
A video gets a card with its poster, a play glyph over the middle and its
length on the poster's foot, and a caption with its own size and length
(`clip.webm - video 1280x720 0:12`); the lane's detail line gives its own
size, codec, length and whether it has sound, and a screen reader hears the
same. Nothing plays on its own and nothing makes a sound: a card never
starts a video. A video opens paused within the same padded 90% split viewer.
Its picture scales up to fit without cropping. A central Play affordance
appears while paused; playback feedback fades after starting. The Play/Pause,
sound, seek, time, Theater and Fullscreen controls sit beneath the picture
when there is room, including when letterboxing leaves a large gap to the
viewer's footer. For portrait video, the controls use the side margins to keep
seeking and time visible. Play/Pause has a 44-logical-pixel target. The
timeline spans its own row with a 24-logical-pixel hit area; its thin track in
the theme accent grows and reveals a round seek handle on hover or drag. The
accent retains contrast against the dark strip. Narrow players move the time
label to its own line. Short viewers keep their header controls.

Click the picture, press K, or use Play/Pause to toggle.
T switches to a larger Theater view within 90% of the window, preserving padding.
F toggles native fullscreen; Esc leaves fullscreen first, then closes the viewer.
Closing or pinning restores fullscreen only when the viewer entered it. Images
and documents retain their existing fit and pan behavior. `preview_overlay`
reports `presentation` as `pane`, `theater`, or `fullscreen`.

The lane's `▶` (Space while it holds the keyboard;
`perform_action` `video_play`) plays the video in the lane in a sandboxed
worker of its own. On Linux, trusted ffmpeg decodes picture and sound; a
separate PCM broker plays the sound through a PulseAudio-compatible service.
If output is unavailable, video continues silently with an Unavailable notice.
On macOS, AVFoundation plays sound; external ffmpeg playback remains silent.
`‖` pauses it, the bar under the picture shows where it is and a press or
drag moves it there, `♪` (M while
the lane holds the keyboard; `perform_action` `video_mute`) mutes the sound
or lets it be heard, and the footer says when it plays muted, why it plays
without sound, or why it stopped. `perform_action` `preview_play`
plays a silent preview instead, eight frames from across the video shown in
turn for its eighth of the length, at most twelve a second and two at the
least, until `■` stops it; its footer says "Silent preview" with the moment
each frame shows, and its frames come from the sandboxed worker within two
seconds, or the poster stays and the footer says why. A control client may
press `▶` or run either action, but no video or preview starts while Kettle
handles a control request or a Lua script's action: either reads the file
again. Nor does a video move for one (Left or Right while the lane holds the
keyboard, a drag along the bar), since a move opens the video again where it
lands: the video and its bar stay where they are. It may mute a playing
video's sound, but never unmute it. `ui_geometry` reports a lane's bar among its controls (`scrubber`)
and, while a video plays, is paused or stopped where it stood, its
`playback`: `state` (`playing`, `paused` or `stopped`), `position_ms`,
`duration_ms`, whether a frame shows (never the frame), and its `sound`:
`heard`, `muted`, or why there is none (`no_track`, `decoder_silent`,
`unsupported`, `unavailable`, `off`), `null` until its worker said. With `video-preview-hover` on, and
motion allowed (`reduce-motion`, macOS's Reduce Motion), the real pointer
resting on the lane's picture loops the frames a preview the user started
left, for at most four seconds, reading nothing; a pointer a control client
moves does not count.
When no decoder reads a video the user previews by its path, it shows as a
file card, whose lane says ffmpeg may add one (`brew install ffmpeg` on
macOS, the system's packages on Linux); Kettle never installs it.

HEIC and AVIF photos are drawn by the platform's own decoder in the confined
worker:

| System | HEIC | AVIF |
|---|---|---|
| macOS (ImageIO) | yes | yes from macOS 13; before it, with ffmpeg 7.1 or later |
| Linux with ffmpeg 7.1 or later (Ubuntu 26.04's is 8.0) | yes | yes, with an AV1 decoder (`libdav1d` or `libaom`) |
| Linux with an older ffmpeg (Ubuntu 22.04 and 24.04) or none | file card | file card |

The external decoder needs FFmpeg 8.1 or later for multi-tile photos.
FFmpeg 9 and later can preview a single tile that fills the picture when
ffprobe can verify its geometry and the absence of a display transform.
ImageIO also handles cropped and transformed single-tile groups.

Clicking an inline card opens that card's item in the configured preview
presentation (`media-open-mode`). A card
takes a primary press, and its release, before anything else in the window
except open dialogs and the lanes, so the program behind it sees neither.
The release opens the item when it lands on the same card and no dialog has
opened over it since the press; otherwise it goes nowhere. A Shift-click selects text
and the wheel scrolls or reaches the program, as they would without the
card. A press on a card that has been on screen where it is for less than
half a second is ordinary input, so one that scrolls under the pointer
cannot take a click meant for text. The pointer turns into a hand over a
card a click would open and the card is outlined in the accent, so it is
clear which press the card will take; a still pointer gets them as the card
settles. The first card a user ever sees with its image shown says "Click
to open" on a strip along its foot for ten seconds, or until a card is
opened; `ui-tips.json` beside the config file records that it showed, so it
never shows again, and of two Kettles running at once only one shows it. It
waits for a card whose image is on screen with no dialog or menu over it.
A right-press on a settled card opens the card's menu instead of the
terminal's: Open, as a click does, and, where this platform permits one
viewer, Open in Preview (macOS) or Open in Image Viewer (Linux, Loupe at
`/usr/bin/loupe`, with `/usr/bin/eog` as a fallback). That row hands the viewer
a fresh PNG of the pixels
Kettle shows, from a private store that keeps the newest 32 copies and
128 MiB and is deleted on exit; a row acts only while the card still shows
the item, at the generation, the menu named. A video's row is Open in
QuickTime Player (macOS) or Open in mpv (Linux, at `/usr/bin/mpv`) instead:
it hands the player a private copy of the video's file, never its poster,
only while the file is still the one shown and only in a format that player
reads (QuickTime Player: H.264, HEVC, MPEG-4, ProRes and Motion JPEG in MP4
or QuickTime; mpv: every container Kettle recognizes), from a store that
keeps 8 copies and 8 GiB, copies videos up to 4 GiB, and is deleted on
exit. The player opens paused. A PDF's row is Open in Preview (macOS) or
Open in Document Viewer (Linux, Papers at `/usr/bin/papers`, with
`/usr/bin/evince` as a fallback): it hands the viewer a private copy of the
PDF, never a picture of its page, made from the file it was shown from
while that is still the one shown, or from the bytes a request carried, and
kept only once its every byte matches what was shown, from a store that
keeps 8 copies and 512 MiB and is deleted on exit. A file shown as itself
has Show in Finder (macOS) or Show in Folder (Linux) instead, as its lane's
`↗` does: it opens the file's folder with the file selected, never the file,
only while the path still names the file shown. On Linux it asks the
desktop's file manager over the session bus (`org.freedesktop.FileManager1`),
and only a known file manager the user runs (Nautilus, Nemo, Caja, Dolphin
or Thunar, installed where only root may change it) receives the file. A
notice says why an open did not happen.
Nothing a program prints opens another app.
`kettle ctl send_mouse` clicks a card the same way. Quick select (`hint_mode`) labels each card on screen in the
focused pane, and picking its label opens it; text in a card's rows is its
marks, so it gets no label of its own. Screen readers see each card as a
button named for its item's title, kind, size and sender, as the lane
names it (never by its card id), and pressing it opens the preview. Neither
opens anything while a dialog or a menu is up. Only the user, or full control, opens
it. The default centered viewer takes keyboard ownership: `send_keys` and
`send_text` to any pane in that window return `busy` and write nothing until
it is closed. Use `dispatch_ui_key` for viewer controls, including `escape`
to close it. `list_panes` reports each pane's shelf as
`media_shelf`: item, generation, title, kind (the `show` result's word, so
a Markdown file's gallery is `markdown`), size, warnings, `verified`,
`from_user` (the user previewed it from the pane), the
`sender` of an unverified item (`executable`, `pid` and `signer`, null when
unknown) and whether its pixels are `held` or
`released`, or `none` for a file shown as itself, which adds `file` as the
`show` result does.

### Which pane is calling

Every pane starts with `KETTLE_PANE_ID` (its pane id) and `KETTLE_PID` (the
Kettle process) in its environment, set after your `env` entries so config
cannot change them. They are hints: a program in the pane can still change
them.

What Kettle believes instead is the process tree. A client's first request
carries a claim about itself, `caller: {pid, start_token, pane_hint, pid_hint}`.
`start_token` is a decimal string: the platform's process start instant (clock
ticks since boot on Linux, microseconds since the epoch on macOS, a creation
`FILETIME` on Windows). Kettle reads the connecting process from the kernel the
moment it accepts the connection, and believes the claim only if its pid and
start match. It then walks the caller's parents, at most 64 links, on the
connection's own thread. Each parent must be alive, readable, and no younger
than its child, and the child must still name it after the parent is read. The
caller is *verified* in a pane when that pane's own child process, whose
identity Kettle read when it spawned it, is one of those ancestors. The nearest
such pane wins.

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
`missing_claim` (no claim or no start token, as from older clients),
`invalid_claim` (the first frame was malformed), `claim_changed` (a later
request claimed another process), `peer_unavailable`, `claim_mismatch`,
`peer_exited`, `peer_started_after_accept`, `ancestor_unavailable`,
`parent_younger_than_child`, `chain_changed`, `cycle`, `depth_exceeded`,
`deadline_exceeded`, `no_pane` or `unsupported`. `hint` repeats the pane the
caller's environment names, only when it names this Kettle and one of its
panes; it never makes a caller verified.

The first nonblank frame fixes a connection's claim. A connection that starts
without one, or with a malformed one, stays unverified; a later request that
claims another process makes it unverified for good. `kettle ctl` and `kettle
mcp` send the claim automatically; a client inherited across `fork()` refuses
to speak. A parent the walk cannot read ends the chain, so a caller outside
Kettle reads `no_pane`, and a daemonized, reparented or `tmux`-hosted process,
whose chain no longer runs through a pane's child, is unverified. Verification
describes the process the kernel names when Kettle accepts the connection,
before reading any request, and the first request must claim that process.
Linux and Windows name the process that connected. macOS names the last process
to use the socket by then, so a descriptor handed on before Kettle accepts
binds to the process that received it; that process must then claim itself and
run in the pane, so an outside process reaches a pane only through the
cooperation of a process inside it. A descriptor handed on after acceptance
cannot match the claim, and no platform here names the writer of each later
frame. Only `get_state` checks its caller today, so other methods cost nothing
extra.

The endpoint is local-only and user-private. Unix uses a `0600` domain socket;
both accepted servers and connecting clients compare peer credentials with the
effective uid. Windows rejects remote named-pipe clients, gives every pipe an
exact token-user owner plus a protected owner/SYSTEM/Administrators DACL, and
then compares the connecting process or pipe owner with the exact current
token-user SID. A client authenticates that server identity before sending any
request bytes: the kernel must name the registry entry's pid at the other end,
and that process must still be the instance the entry recorded. A client picks
the server `--pid` names; else the Kettle it runs inside, by matching its own
ancestors' pids and start times against registry entries; else the one
`KETTLE_PID` names; else the newest. A server chosen by name or ancestry is
the only one tried, so a failure there never lands a request in another
Kettle. Because the registry directory comes from the environment, each
server also leaves a `<pid>.alias.json` pointer where the OS puts the registry
for this user (`/run/user/<uid>` or the account's home on Unix, the Local
AppData known folder on Windows), and clients read that location too, so one
started with a stripped environment still finds its Kettle. Tests and smokes
set `KETTLE_TEST_OS_CTL_DIR` to an absolute directory that stands in for that
location, or to anything else to leave it out, so a Kettle under test neither
writes there nor finds the user's own (see
[the account's control registry](testing/gates.md#the-accounts-control-registry)). The pointer only
names the real entry, which is read and checked in its own registry. A
quitting Kettle removes its entry, socket and pointer before its quit waits
on anything, so no client finds it while it saves. That holds for closing its
last window, for Quit, and on macOS for ⌘Q, the Dock's Quit and logging out,
which end in AppKit's `exit()` and run no destructor. One that crashed or was
killed, including by `SIGTERM`, which the GUI does not handle, or one Windows
ends at logoff or shutdown (winit passes it no notice) leaves them behind, so
each starting server also removes, on a background thread and under the
pointers' lock, up to 256 pointers per location whose server is gone. A pointer records
its server's start time: it goes when that pid is not running or now belongs
to a process that started at another time, and it stays while that process
runs, wherever it points. A pointer from an earlier release has no start time
and goes when the registry or entry it names no longer exists, or that entry's
own start time shows its server gone. Discovery
ignores links, unsafe permissions, mismatched pids, and non-v1 records. A discovery reads at most 1,024 registry entries from a
walk of at most 8,192 directory entries, since each server's socket sits beside
its entry; presence walks inspect at most 1,024 entries. A server unlinks its
socket when it shuts down. Pruning a dead server's entry also removes that
server's socket, and a starting server removes `ctl-<pid>.sock` files left in
the registry directory. Those two removals happen only under the registry
lock, only when no entry names the socket's pid and that pid is not running,
and only after confirming the socket is still the file that was checked. Unix
cannot unlink by descriptor, so a socket replaced between that confirmation
and the unlink would still be removed. A starting
server holds the lock from before it binds until its entry is written; if it
cannot get the lock within 2 seconds it starts without sweeping. Sockets on
the long-path fallback endpoint are removed at shutdown or by pruning, but not
by the startup sweep.

This is intentionally a **same-OS-user trust boundary**, not per-client
authorization. Enabling `read-only` lets any process running as that user read
terminal contents, pane/process metadata, UI geometry, and subscribed events
across every window in the Kettle process. Enabling `full` additionally lets
any such process inject text, keys, and mouse input; invoke Kettle actions; run
commands; resize windows; and write screenshots. There is no per-client prompt,
pairing token, capability grant, or consent dialog after the server is enabled.
That is acceptable for the documented opt-in model because same-user processes
are trusted like the Kettle process itself. If that is too broad for a machine,
leave the server off, use `read-only`, or run untrusted programs under a
different OS account. A future threat model that distrusts same-user processes
would require per-client capabilities/consent rather than another pathname or
DACL check.

Then drive it with `kettle ctl`:

```sh
kettle ctl get_state                                   # version, theme, pid, mode
kettle ctl list_panes                                  # id / tab / cwd / size / focus
kettle ctl read_screen                                 # focused pane's visible text
kettle ctl read_screen --pane 3 --json '{"scrollback_lines":200}'
kettle ctl read_cells --raw                            # text cells + underline/strikeout attrs
kettle ctl ui_geometry --raw                           # window/tab geometry for UI diagnostics
kettle ctl send_text --text "ls -la"                   # type into the focused pane
kettle ctl send_keys --keys "enter"                    # …then press Enter
kettle ctl send_keys --keys "escape,:,w,q,enter"       # press keys/chords (v2.20)
kettle ctl send_mouse --json '{"event":"click","x":20,"y":10,"button":"left"}'
kettle ctl resize_window --json '{"width":900,"height":560}'
kettle ctl perform_action --text "start_search"        # dispatch app chrome actions
kettle ctl dispatch_ui_key --keys "n,e,e,d,l,e,enter"  # drive the open modal (Search here); never PTY input
kettle ctl wait_for --text "INSERT" --json '{"timeout_ms":5000}'   # block until on screen
kettle ctl run_command --text "cargo build"            # run + wait for the result
kettle ctl events                                       # stream the event feed (NDJSON)
kettle ctl schema                                       # the protocol's JSON Schema (no Kettle needed)
kettle ctl get_state --pid 12345                        # target a specific kettle
```

Note: `--text` is literal — backslash escapes like `\n` are **not** decoded —
so press Enter with `send_keys`, not a trailing `\n`.

`kettle ctl events` prints `kettle ctl: listening for events` on stderr once
it is subscribed, so a script can wait for that line before it causes the
events it expects.

### Using Kettle from your own tool

A tool shows media with `kettle show` (with `--inline`, as a card under its
own output; see [Showing media](#showing-media)) and drives everything else
with `kettle ctl METHOD --json '{…}' --raw`, which prints the reply's
`result` as one JSON line. `kettle ctl schema` prints the protocol's JSON
Schema (draft 2020-12, `$id` `urn:kettle:control:v1`), with no running
Kettle needed: the request and reply envelopes, every error code, the event
messages, and each public method's params and result, so what `--json`
takes and what `--raw` prints can be checked with any validator. The
results of `ui_geometry` and `dispatch_keybind` are diagnostic, and left
open. A schema's string lengths count characters, so the byte limits (1 MiB
a request line, 768 KiB a reply or event line) are in its descriptions. The
methods Kettle's own adapters use (`agent_launch`, `card_pickup`) are not in
it, and change with them. The schema describes the socket's lines too, but a
client that speaks to the socket itself must find the server and claim its
caller as `kettle ctl` does, which only `kettle ctl` and `kettle show` are
supported to do. Kettle's tests check the schema against the methods, this
table, the error codes, the `show` parser and real replies.

### Methods (protocol v1)

| Method | Mode | Result |
|---|---|---|
| `get_state` | read-only | version, pid, mode, `policy` (`{server: "off"\|"read-only"\|"full", display: bool}`, the policy in force), `caller` (whether the connecting process runs in one of this Kettle's panes; see [Which pane is calling](#which-pane-is-calling)), theme, focused pane, `windows` (count), `focused_window` (seq), `window_title`, `media` (`{availability: "checking"}` until the first check finishes, then `{availability: "available"}` or `{availability: "unavailable", reason}`; reasons: `worker_missing`, `unsafe_worker_file`, `unverified_worker`, `no_install_location`, `unsupported_platform`, `check_failed`, `not_configured`, `stuck_workers` (two killed workers would not exit; media is off until Kettle restarts); and always `video`: `{decoders, gstreamer: "not_used"}`, the decoders a worker here tries in order (`["avfoundation", "ffmpeg"]` on macOS, `["ffmpeg"]` on Linux, `[]` on Windows), which is release policy, not a search: a missing ffmpeg shows when a job fails with `backend_unavailable`). Availability starts no worker; each render still requires the matching build handshake. Asking never waits on the check; each ask starts a fresh one in the background |
| `list_tabs` | read-only | every window's tabs: `window` (seq), index, title, active, pane ids |
| `list_panes` | read-only | every window's panes: id, `window` (seq), tab, title, cwd, cols/rows, focused, argv, child_pid, agent_attached, read_only, optional `exited`, `media_shelf` (see [Showing media](#showing-media)) |
| `read_screen` | read-only | visible viewport text + cursor + `cursor_visible` (DEC ?25) + history metadata + selection presence/range; `include_selection: true` includes selected text only when its preflight is at most 128 KiB (otherwise it is omitted and `selection_truncated` is true); with `scrollback_lines`, returns requested history plus the active screen for command-output capture (params: `pane`, `scrollback_lines`, `include_selection`, and paging fields) |
| `read_cells` | read-only | visible cell grid plus selected attributes (`any_underline`, underline variants, strikeout, underline-color presence) for renderer diagnostics without OCR |
| `ui_geometry` | read-only | live window geometry, OS focus state and `fullscreen` (the live native window state): surface/content rects, renderer cell metrics, `text_presentation_face` (the monochrome face this system serves text-presentation codepoints from when neither the configured font nor a monospaced system face has them, or null when it has none and kettle leaves them on the platform cascade), resize-overlay grid, tab-bar segment/new-tab rects (`settings`, now zero-sized when omitted, plus `header_height` and `header_title_rect` for two-row GNOME headers), tab segment `path`/`fitted_title`/`label` diagnostics (`label` is the painted text: `tab-format` around the fitted title plus any recording notice), each pane's rects, `focused` and `broadcast` role (`sending`, `receiving` or null, as its outline shows it), pane titlebar rect/title/path/`fitted_title` diagnostics, open context-menu rect/rows, cursor, tab drag armed/visible state, additive Search geometry/status/control metadata, the bounds/state of a visible pasted-media receipt, including whether its body is openable, the `inline_cards` on screen (`pane`, `instance`, `rect`, whether it has `settled` so a press is the card's, its shelf `item` and the `label` a screen reader hears; never a card id), `render_uploads` (the renderer's counts of frames presented, GPU buffer writes and bytes, texture writes, text prepares, main/menu prepares (`chrome_prepares`) and skipped writes, whether per-frame instances go through mapped buffers (`mapped_uploads`), and the mapped writes and bytes; a window that only blinks adds frames but no writes, and one printing on shared memory adds mapped writes but no buffer writes), `typed_echo` (counts for comparing builds while typing; every count follows only typed-text keystrokes, a printable character or a backspace, sent to a pane whose output the window had all painted, and only that pane's output, so Enter, Tab, arrows, control keys, pastes, other panes' output and type-ahead into a pane still printing are not counted: `echoes`, the first output wake carrying the keystroke's pane's output; `split_echoes`, echoes whose pane wrote again within 3 ms; `frames_presented` within 150 ms of such a keystroke and the `output_frames` among them that painted new output of its pane; `intermediate_frames`, output frames that a newer write of that pane superseded within 3 ms of their capture, so the in-between state of a split echo reached the screen; `late_superseded_frames`, superseded later but within one refresh; `settled_echoes`, settles on macOS that waited the full 3 ms and then requested the frame, because the pane's echoes had recently split; and `settled_early`, settles that requested the frame before the 3 ms, when Kettle handled the wake of the echo's second write; a settle is counted once, when it requests its frame, so the two never count the same one. A settle another frame painted first, or a hidden window cancelled before it requested its frame, is in neither, while one cancelled after its request stays counted; an echo whose writes had all arrived when its first wake was handled never waits and is in neither), and `cursor_blink` (who draws the blink, `gpu` or, on macOS, the window server's `layer`; the layer's device-pixel `layer_rect`; `phase_on` and `next_edge_ms` for the phase the screen shows; `handoffs`, `exits` (frames that ended a layer blink), `hides` (layer hidden without a frame on focus loss, occlusion, a size or scale change, or a renderer rebuild) and `exit_frame_us` (count, p50 and p95 of the last 64 exit frames, and the lifetime max; timing includes transaction begin, render, commit and flush); and `fallback`, why this window keeps the GPU blink, or null). Reading `ui_geometry` draws no frame, so it never ends a layer blink or forces a pending repaint. The resize performance probe must use its resize action to request the frame. Search omits its query and matched terminal text; receipts omit retained paths, extensions, and pixels; `render_uploads`, `typed_echo` and `cursor_blink` carry counts and geometry only |
| `screenshot` | full | save a live PNG (`pane`, `full_window`, `path`, or all four window-relative physical-pixel `crop_*` fields); filesystem writes are never allowed through read-only mode |
| `subscribe` | read-only | switches the connection to the event stream |
| `wait_for` | read-only | block until the screen matches (`text` substring / `regex` / `quiet_ms` settle — AND when combined; `timeout_ms` default 30 000; `poll_ms` default 100, clamped to 50–5000). Returns `{matched, elapsed_ms, polls}`; a timeout is `matched: false`, not an error. Runs on the connection thread — the UI is never blocked. The screen-text regex runs against per-line right-trimmed, newline-joined text — use `(?m)` end-of-line anchors rather than end-of-string |
| `send_text` | full | type text into a pane (`pane`, `text`) |
| `send_keys` | full | press 1–1,024 named keys / chords (`pane`, `keys: ["escape","ctrl+c","down","G",…]`), with 64-byte tokens and a 64 KiB encoded-byte budget. Tokens: key names (`escape`, `enter`, `tab`, `backspace`, `delete`, `insert`, `space`, arrows, `home`/`end`, `pageup`/`pagedown`, `f1`–`f12`), chords with `ctrl`/`alt`/`shift`/`super` (+ aliases), or single characters (case preserved). Encoded through the same path as GUI keystrokes against the pane's live modes (DECCKM- and negotiated Kitty CSI-u-aware); all tokens parse before any byte is sent |
| `dispatch_keybind` | full | diagnostic app-keybind dispatch (`logical`, `physical`, `mods`) using the same resolver as real window keyboard input. Unmatched or falling-through chords are not encoded into terminal input, but matched actions can write PTY bytes (for example `SendText`, including the default macOS Cmd+Backspace binding that sends Ctrl+U) or start processes. It returns the candidate triggers, matched action, whether a modal blocked dispatch, and `terminal_fallthrough: true` when the real keyboard path would hand the chord to the program instead: a default `Alt+Arrow` focus chord you did not bind yourself with no visible pane in that direction (including every zoomed multi-pane tab), or, under `keybind-yield = auto`, a default chord the focused pane's program owns (see [Keys a program shares with Kettle](TERMINAL-CLIENT-COMPATIBILITY.md#keys-a-program-shares-with-kettle)) |
| `dispatch_ui_key` | full | press 1–64 pre-parsed key tokens (each at most 64 bytes) in the currently open supported Kettle modal — a confirmation, a context menu (including the header dropdowns), quick-select hint mode, the command palette, the theme picker, Settings and its path prompt, the layout picker, the SSH launcher, the title editors, or Search, resolved in that order. Each modal consumes them through its own real key handler. With Search open, a token the bar does not use runs the Kettle shortcut bound to it, as a key press would; shortcuts that type into the terminal do nothing. No token is ever encoded as terminal input or written to the PTY — but a modal's own Enter can dispatch its normal action, and some of those do reach a PTY or spawn a process (the palette runs the selected command, the SSH launcher opens a session, the layout picker spawns `kettle --layout`). Same privilege tier as `perform_action`, which is why both require full agent mode. The reply names the modal it typed into. All tokens validate before the first state change, the batch stops early if the modal closes mid-way, and no open modal is an error |
| `send_mouse` | full | deterministic mouse input for diagnostics (`event`: `move`/`press`/`release`/`click`/`wheel`, window-relative `x`/`y`, `button` (`left`, `middle`, `right`, `back` or `forward`; `back` and `forward` reach a mouse-tracking program as the physical buttons do, xterm buttons 8 and 9), `wheel_lines` **or** `wheel_delta`, optional event-local `mods`). Synthetic motion can expand a pasted-media receipt but does not retarget the OS cursor or unrelated tab hover. A wheel event takes exactly one of `wheel_lines` (signed whole scroll lines, entering downstream of quantization; a program that reports the mouse gets one wheel report per three lines, at least one) or `wheel_delta` (signed raw wheel detents, fractions allowed — runs the real `LineDelta` sub-detent accumulator, so it can emulate a precision touchpad; one wheel report per whole detent, except on macOS where an isolated sub-notch `LineDelta` reports immediately under the classic-wheel rule) |
| `resize_window` | full | request a live window client-area resize (`window`, `width`, `height`) and let the normal renderer/PTY resize path process it; a size larger than the renderer can draw and present is reduced, and `applied` reports the size used |
| `perform_action` | full | dispatch a named Kettle app action (`action`, for example `start_search`, `command_palette`, `new_ssh`, `hint_mode`, `edit_tab_title`). The control-only `focus_window` action shows and focuses its target without toggling visibility. Use this for app chrome that is not pane input; `send_keys` intentionally writes terminal keystrokes to the focused pane |
| `run_command` | full | run `command` in a pane, reply with `{exit_code, duration_ms, output, output_truncated}`; capture is capped at the newest 10,000 retained lines and then 512 KiB, and `output_truncated` is true if either cap drops output; trailing blanks past the byte cap, which the capture trims anyway, do not count |
| `show` | display | put an image, SVG, Mermaid diagram, Markdown diagram gallery, PDF page or video poster on the shelf of the caller's pane, or a file it does not draw as a file card, reply with `{pane, verified, window, item, kind, width, height, warnings}` once it is there (see [Showing media](#showing-media)) |

**Multi-window**: a kettle process can host several OS windows.
`list_tabs` / `list_panes` enumerate them all, ordered by window seq;
`index`, `tab`, `active`, and `focused` are *within-window* values — the
`window` field disambiguates. Pane ids are process-global and stable across
tab moves/tear-offs, and an explicit `pane` param targets a pane in **any**
window (without one, the focused window's focused pane is used).
When `pane` or `window` is supplied explicitly it must be an unsigned integer
that identifies a live target. A malformed or stale explicit target is an
error; Kettle never falls back to the focused pane/window for that request.

`list_tabs`, `list_panes`, `read_screen`, and `read_cells` are paged. Pass
`limit` (1–4096); when `truncated` is true, repeat the same fully parameterized
call with `cursor` set to the returned `next_cursor` and `snapshot` set to the
returned `snapshot`. The snapshot token
binds to parameters such as `pane` and `scrollback_lines`; dropping them changes
the result being paged. A `stale_snapshot` error means live terminal state
changed between pages and the read must restart. Small results remain one page.
`read_screen` additionally reports `text_truncated` if one pathological terminal
line alone exceeds its 256 KiB text budget. Its complete stable-pagination
snapshot is preflighted at 512 KiB before allocation; larger scrapes return
`response_too_large`. Live-state collection and visible-cell capture stop at
262,144 items before building JSON values.
Every control request is capped at 1 MiB and every response/event at 768 KiB;
protocol peers must send exactly `v: 1`.

The control server admits at most eight peers. A request connection must send a
non-empty frame within 30 seconds; after its first byte, the newline has an
absolute five-second assembly deadline that byte-by-byte drips do not extend.
Responses and events have five-second writes. UI-dispatched replies have a
610-second ceiling (the longest `run_command` is 600 seconds), and subscribers
receive a bounded keepalive every 20 seconds so an unread stream eventually
backpressures and is reclaimed. A subscriber whose client exits frees its slot
at once. These are availability limits, not permission boundaries.

On the client side, a request that ends without its response — a deadline, a
cancellation, a breach of the buffered-event bound, malformed data — retires
that connection, because the response still in flight would otherwise be read
as the next call's. Retiring closes the transport there and then, so the
server's connection slot is released without waiting for the client to be
dropped. A request whose deadline expired before any of it reached the wire is
not retired: the server never saw it. `kettle ctl` and the MCP bridge open a
connection per invocation; an embedder that keeps one open must reconnect. A
cancelled or timed-out mutation is of unknown fate — the server may already
have performed it — and the error text says so, because the agent reading it is
the one deciding whether to retry.

`run_command` uses matching OSC 133 begin/end tokens automatically when an
updated bundled Bash, Zsh, Fish or PowerShell integration announces support.
Output and duration begin at the matching command-start marker; unrelated or
stale completions do not finish that request. Commands still execute in the
shell's ordinary global scope. Multiline commands use bracketed paste in Bash
and native editor insertion in Zsh, Fish and PowerShell. Bash 3.2 retains the legacy fallback because it cannot
inspect existing private editor bindings safely. Bash Vi editing also uses
legacy fallback; strict correlation requires its Emacs editor.

Set `require_correlation: true` to refuse an unsupported pane or command before
writing input. The default is `false`, retaining the legacy generation-based
fallback. The CLI and MCP bridge first check
`get_state.features.command_correlation == 1` for strict requests. Embedders
must do the same: old servers ignore unknown request fields and cannot enforce
this flag. The flag must be a JSON boolean.

After a supported command starts, another call returns `busy` until its next
prompt announces support or legacy fallback. This also applies when the strict
flag is omitted: automatic calls must not fall back to legacy matching in the
gap between command completion and the next prompt. A `busy` refusal sends no
input. If a command is running or the shell is announcing its capabilities,
wait for the next prompt before retrying. For other `busy` refusals, follow the
error message.

Correlation capability does not reserve the shell's input stream. Use an
interactive shell at its ordinary prompt. If queued input starts a foreground
reader, it can consume a later submission before the editor receives it. A
timeout leaves execution uncertain; inspect the pane before retrying a command
with side effects.

Legacy `run_command` uses the shell's OSC 133 command-end marker to learn the
exit code. **Without shell integration** there is no marker, so the call returns
`{timed_out: true, …}` after `timeout_s` (default 15) with a hint to add the
output of `kettle --shell-integration <shell>` to the shell's startup file and
start a new shell (see [SHELL-INTEGRATION.md](SHELL-INTEGRATION.md)). Output is
still captured either way.

A live pane with **Read only** enabled (right-click menu / `toggle_read_only`)
rejects `send_text`, `send_keys`, and `run_command` with `read_only`.

A pane held open after its process exits rejects `send_text`, `send_keys`, and
`run_command` with `exited`. The pane's banner offers **Restart (Enter)** and
**Close (Esc)**. Use one of those actions or target a different pane.
`list_panes` includes `"exited": {"exit_code": 7}` for a held pane that exited
with code 7. The `exit_code` is `null` while the exit status is pending. The
`exited` field is omitted for a live pane.

### Driving an interactive app (v2.20)

`send_keys` + `wait_for` together make interactive TUIs scriptable without
sleep-and-pray. Editing a file in vim from an agent:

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

The same flow over MCP uses `kettle_send_keys` / `kettle_wait_for`. Read the
screen between steps with `read_screen` — its `cursor` + `cursor_visible`
(DEC ?25) tell you where input would land and whether the app is showing a
cursor at all (vim's command line, fzf and less hide it).

Events (after `subscribe`): `command_finished`, `pane_focus`, `title`,
`agent_attached`, `protocol_notification` (`{title, body}` from a pane's OSC 9
or OSC 777 notification, with control and bidi formatting characters removed
and whitespace runs collapsed; sent whether Kettle shows it as a toast or a
desktop notification), `tab_moved` (`{from_window, to_window, tab}` — a tab
was torn off / moved to another window), `ping` (idle keepalive), and `lag`
(when a slow subscriber's queue overflowed).

### When an agent attaches a pane

A pane targeted by a control connection shows the `agent-badge` prefix (default
`"[agent] "`) in its per-pane titlebar, and an `agent_attached` event fires. Set
`agent-badge = ` (empty) to disable, or to any glyph you like (`agent-badge = 🤖 `).

On macOS, the private performance harness can set `KETTLE_CURSOR_EXIT_CONTEXT`
and select `RUST_LOG=warn,kettle::cursor_blink=info` to request bare
`cursor_exit_v1` records on stderr. The context is a bounded JSON object with
exactly `contract`, `launch_id`, `calibration_keys`, `warmup` and `keys`.
`contract` is `cursor_exit_v1`, `launch_id` has 32 hexadecimal characters,
`calibration_keys` is 6, `warmup` is an unsigned count and `keys` is positive.
The file must be a regular file owned by the effective user, with one link and
no group or other permissions. Final symlinks are refused. Read it once at
launch; later edits do not affect the stream. This protocol uses no control
polls. Without this opt-in, the existing duration log and
`ui_geometry.cursor_blink` retain their format and meaning.

## `kettle mcp` — MCP server

Expose all of the above as Model Context Protocol tools, so Claude Code/Codex get
kettle as native tools. For agent previews, the first-run route needs no
registration: Kettle's Claude Code plugin and the `codex` function `kettle
agent-setup --print` prints start `kettle mcp --display` for each session
(see [Kettle's Claude Code plugin](#kettles-claude-code-plugin) and
[Codex's launch function](#codexs-launch-function)).
Register it by hand only for another client, or for full control.

```sh
claude mcp add kettle -- kettle mcp
```

Or a project-scoped `.mcp.json`:

```json
{ "mcpServers": { "kettle": { "command": "kettle", "args": ["mcp"] } } }
```

### Display only: `kettle mcp --display`

`kettle mcp --display` offers one tool, `kettle_show`, and nothing that reads
the screen, types, runs commands or drives Kettle. It needs agent previews,
never full control. The full server (`kettle mcp`) offers the same
`kettle_show` among its tools; it needs only what the display server needs.
Its arguments are exactly one source, `mermaid` (Mermaid source, at most
64 KiB of UTF-8) or an absolute `path` (an image, SVG, Mermaid, Markdown,
PDF or video file, at most 4 KiB), and an optional `page` for a PDF path
(counting from 1), `title` (at most 4 KiB) and `key` (at most 256
bytes), none of them empty; other media bytes go through `kettle show -`
instead. The schema says what is checked, except the one-source rule, which
the description states and the server enforces, since Claude Code drops a tool
whose schema has a top-level `oneOf`: each string's `minLength` of one, the path's absolute pattern, and each byte cap
as its `maxLength`, a bound no string within the cap exceeds, since JSON
Schema counts characters; text of wider characters can pass it and still be
over the byte cap, which `kettle_show` refuses as `too_large` before it
sends anything. It finds its Kettle the strict way `kettle show` does, the one the
server runs inside, and returns one plain line and status-only structured
content (`status`, `delivery: "shelf"`, `pane`, `window`, `item`, `verified`,
`kind`, `width`, `height`, `warnings`, `model_has_seen: false`), never the
media. When a hook session asked for a card and none came, the receipt adds
a fixed sentence saying no card shows, with a sentence for the word when
Kettle gave one. Its structured content also adds `card_reason` for the known
words `untraced`, `not_launched` and `pane_cannot`. The field is an open
string in the show result; the MCP receipt omits an unknown word and says
only that no card shows, as it does when Kettle gave no word. No reason field
or sentence appears for a session that asked for no card. Failures are `isError` results in the fixed wording of [Showing
media](#showing-media), with structured content of `status: "failed"`, the
fixed `code` and `reason` (Kettle's own, or the client's: `stdin_unreadable`,
`unknown_refusal`, `unknown_reply`) and `model_has_seen: false`, and nothing
else: no path, source or card. The instructions, in both modes, follow where the
server runs. Inside a Kettle pane (a Kettle that serves agent previews or
control and that it descends from or a live `KETTLE_PID` names, or
`TERM_PROGRAM=kettle`) they say when to show media: after writing or editing
a Mermaid file or making an image the user should see, by its absolute path;
a useful diagram in the reply by its source in `mermaid`, keeping the source
in the reply; not trivial diagrams. They also say to reuse `key`, that
showing is not seeing, to tell the user once and not retry when no card shows,
and never to change configuration or install software. In tmux inside a Kettle pane,
known only by a live `KETTLE_PID` naming such a Kettle, they add that media
goes to the pane tmux was started from, marked unverified, or is refused.
Elsewhere, a Kettle that serves neither included, they say not to call it.
The full server says the same after its own tools.
These are guidance only: `kettle_show` still finds its Kettle the strict way.
How much of them a harness shows its model differs. Claude Code shows the
instructions and loads the deferred tool through its tool search when a
turn calls for it, so it shows files, images and reply diagrams unasked
(15 of 15 such prompts in the 2026-10-10 acceptance run, and none of 20
ordinary ones). Codex CLI 0.162 always defers MCP tools and shows its model
neither a server's instructions nor a tool's description, so it shows media
when asked: "show it in Kettle" (14 of 15) or naming `kettle_show` (15 of
15), never unasked (0 of 15). Neither model claimed to have seen what it
showed. Kettle sets no `anthropic/alwaysLoad`: Claude Code finds the tool
without it.
On the 2026-07-28 revision, `server/discover` marks them `cacheScope:
"private"` and `ttlMs: 0` in both modes, since they depend on where the
server runs; the legacy `initialize` carries the same words.

For a client the plugin and the function do not cover:

```sh
claude mcp add kettle-display -- kettle mcp --display
```

**Inline cards (Claude Code).** Launched by Kettle's own Claude Code plugin
(with the hidden `--claude-card-hook`), in an interactive session
(`CLAUDE_CODE_ENTRYPOINT=cli`), `kettle_show` also asks for a card under the
call, keyed by the call's `_meta["claudecode/toolUseId"]`, never by anything in
its arguments. The caller must run this server in the pane receiving the
item. macOS validates Anthropic's signature and `com.anthropic.claude-code`;
Linux requires a [checked native launch](#linux-card-launches). Other callers
keep shelf delivery. Kettle
builds the card: a block of placeholder cells, a quarter of the pane's lines
(three to eight) and as wide as the image's shape allows, then a caption of
the file's sanitized name and its kind and size (kind and size alone for media
sent as bytes; a title never reaches a card). A pane too narrow to print the
hook's label on one line, 61 columns, gets no card. The server keeps that text
for five seconds; the plugin's hook collects it once through the hidden
`kettle_card` tool (`{tool_use_id}`; a call carrying the model's own tool-use
id is refused) and prints it under the call, where Kettle paints the image
over the cells. The model's result says only that the media shows below the
call (`delivery: "card"`) and that it has not seen it; nothing of the card
reaches the model, and `kettle ctl`, whose output a model may read, refuses
to ask for a card. A pane holds at most 64 cards, a harness owns at most 32
and registers at most four a second; a card retires when its harness exits,
its pane closes, or its item leaves the shelf or is replaced. A card shows
once: if its text is printed again in the pane, as a replayed transcript
would, only the latest copy shows and the earlier one is blank. Its pixels stay
the shelf's: a card keeps none alive, and an item whose card is on screen is
not released, nor dropped from a full shelf while another item can go
instead. Without a supported launch and plugin, the shelf has the item and
the result says so. Windows keeps shelf delivery.

**Inline cards (Codex).** Launched by Kettle's Codex launch (with the hidden
`--codex-card-hook`), `kettle_show` asks for a card keyed by the call's
`_meta.callId`. macOS validates OpenAI's signature and the identifier
`codex`; Linux requires a checked launch. Both use Claude Code's limits: the same pane, the same limits, the
same card. Codex prints the hook's message under the call after a `↳ Hook ·`
line, its rows four columns in. The launch's own hook collects it once
through `kettle_card`, which the server never lists; the launch enables it
because Codex lets a hook call only an enabled tool. A call carrying the
model's `_meta.callId` is refused, as is one carrying Claude Code's id. The
model's result says only that the media shows below the call.

**Inline cards from your own tools.** Any program in a Kettle pane can print
a card under its output: `kettle show --inline plot.svg` (an image, SVG,
Mermaid or Markdown file, a PDF page, a video, a file Kettle does not draw,
or bytes on stdin) puts the item on the
pane's shelf and prints a card right there, which opens the item when
clicked. Kettle builds the whole card and the command prints it: a
`kettle show` line, the rows of placeholder cells four columns in, and the
caption. A card is printed only when the command runs in the pane, writes
straight to the pane's own terminal (its standard output is the pane's
terminal device, as the kernel says: not a pipe, a file, `script` or `tmux`),
runs in the pane's foreground, and no full-screen program owns the screen.
Kettle checks this when the request arrives and again when the render is
done. Otherwise the item goes to the shelf alone, the result says why in
`inline_refused` (`unverified`, `not_terminal`, `background`,
`alternate_screen`, `too_small`, `limit` or `unsupported`), and the command
notes it on stderr; it still exits 0. A command-line card belongs to the
pane's own child, not to the script that printed it, so a script's cards
outlive the script: a pane has at most 32 of them and registers at most four
a second, and they retire when the pane closes or the item leaves the shelf.
Against a Kettle older than the command, the item goes to the shelf alone
and the command says so. `kettle ctl` never asks for a card, and an agent's
`kettle_show` cards stay its harness's. Windows has no cards.

```sh
kettle show --inline plot.png
dot -Tsvg deps.dot | kettle show --inline -      # Graphviz's own layout, as SVG
python3 plot.py --svg | kettle show --inline -   # any tool that writes SVG
typst compile notes.typ && kettle show --inline notes.pdf   # a document's first page
```

### Reading video: `kettle_video_frames` and `kettle video-frames`

Showing media to the user and reading it yourself are separate. The full
server (`kettle mcp`) offers `kettle_video_frames`, which returns a video's or
animation's frames to the model; the display server, Kettle's Claude Code
plugin and Codex's launch function never offer it, and nothing approves it,
so the harness asks for it on its own, even where `kettle_run` is denied.
It needs no Kettle window: the server opens the file itself and decodes it in
a media worker it starts. Its arguments are an absolute `path` (at most
4 KiB) and, optionally, `start_s` and `end_s` (a window, in seconds, ending
after it starts), `count` (1 to 16 frames, nine by default), `at_s` (one
frame, not with a window or a count), `max_edge` (the sheet's longer edge, up
to 2560 pixels, 1568 by default; larger to read small text) and `select`,
whose one value is `"even"`.

The result is exactly one JPEG image content, a contact sheet with each frame
labeled by its time (`mm:ss`, `h:mm:ss` from an hour, tenths under a
minute), then one text content, the index: the video's duration, size,
codec, frame rate and audio, each frame's time in reading order, how far a
time may be from the instant it stands for, and that the sheet is what was
seen, not the whole video. The times are the frames actually shown, never
the instants asked for, except for a stream whose packets carry no
timestamps, sought by time: its frames stand for their instants within one
frame's length, which the index gives as the tolerance. A single frame is a
one-frame sheet, labeled like the rest. There is no `structuredContent`: Codex hands the
model an image only from a result without it, and a literal `null` stops
Claude Code reading the index.
The whole response, base64 image and index together, fits the 768 KiB
response line in either MCP era: the JPEG is tried at falling qualities, then
shrunk a quarter at a time, and a sheet that fits nowhere is `too_large`;
the index is never cut. Claude Code keeps returned images in its own
session files, as it does any tool's.

Failures are `isError` results in the fixed words of [Showing
media](#showing-media), with `status: "failed"` and the fixed `code`. When
a decoder is what was missing (`unsupported_container`, `codec_unavailable`,
`backend_unavailable`), the text adds that the user can install ffmpeg
(`brew install ffmpeg` on macOS, the system's packages on Linux) and that the
model must not install software itself; a file shown as itself for want of
a decoder (`file.reason` `codec_unavailable`) says the same in its line. `backend_unavailable` with reason
`sandbox` means Kettle could not confine its media worker on this system,
and decodes no video there; nothing to install helps, and the text says
not to retry or ask the user to turn off security.

`kettle video-frames PATH -o OUT.jpg` does the same from a shell, inside the
caller's sandbox, with `--start`, `--end`, `--at`, `--count` and
`--max-edge`. It writes the JPEG whole (a private file under an
unpredictable name, published at the output's name, never over the video),
refuses a folder other users can change unless it is sticky, and prints the
index; it exits 0 once written, 1 otherwise, the failure and any install
hint on stderr. An existing file at the output's name is replaced, as
before, but by steps that cannot destroy a file: on Linux and macOS the two
names are exchanged, and what the exchange displaced is removed only when it
is the file Kettle examined beforehand. A file that takes the name while the
sheet is being written, the video included, is exchanged back and kept, and
the command fails (unless something else has already moved it on, when the
sheet stays); so it does when the name is freed or taken in that time.
Where the filesystem has no exchange, as on some network and removable
volumes, the old file is first moved aside to a private name and the sheet
then takes the free name, so the name is briefly empty and a crash can leave
the old file beside the output under a name beginning `.kettle-`. A
filesystem with neither an exclusive rename nor hard links is refused. The
only files removed are the command's own and the output it examined and
replaced.

What decodes what: GIF, APNG and animated WebP are Kettle's own; on macOS,
MP4 and QuickTime go to AVFoundation first; anything else, or what
AVFoundation cannot read, needs the user's ffmpeg and ffprobe, which Kettle
finds only in `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`,
`/run/current-system/sw/bin` and the Nix profile, never in `PATH`, and runs
only when trusted (see [SECURITY.md](../SECURITY.md)).

The full server's instructions say to use
`kettle_video_frames` to inspect a video, since Read and view_image cannot;
to narrow the window around the moment that matters or take one frame; that
the sheet is what was seen, not the whole video; not to ask for the same
window twice; never to run mpv or timg in a shell; and that showing and
reading are separate operations with separate permissions.

### Kettle's Claude Code plugin

`agent-display-claude-code` (Settings → Agents → Claude Code previews; off by
default, and it needs agent previews) gives Claude Code started in a new
Kettle pane Kettle's own plugin: the display server, run as this Kettle's
absolute path with `mcp --display --claude-card-hook`, and the `PostToolUse`
hook that prints its cards, and a `PreToolUse` hook that allows
`kettle_show` without a permission prompt, as Kettle's Codex launch already
does: the tool only shows the user a file on this computer. Both hooks match
only `mcp__plugin_kettle_kettle__kettle_show`.

Kettle changes none of Claude Code's settings and nothing in its plugin list.
It writes the plugin into its own data directory, in a directory named by the
plugin's contents (`~/Library/Application Support/kettle/agent-plugins/kettle-<hash>`
on macOS, `$XDG_DATA_HOME/kettle/agent-plugins/kettle-<hash>` or
`~/.local/share/…` elsewhere), and puts that directory first in the pane's
`CLAUDE_CODE_PLUGIN_DIRS` (Claude Code 2.1.280 and later). The pane keeps the
entries it would have had, from your `env` or from Kettle's own environment,
except Kettle plugin directories an outer Kettle or an older version left.
Those go even when the pane gets no plugin, since they would skip this
Kettle's checks. Kettles that share the plugins directory install one at a
time. An install removes this executable's plugins from the same or an
older version and plugins whose program is gone, but keeps another installed
Kettle's and a newer version's.

Before each new pane, Kettle checks the directory again without following
links. Each part must be owned by you or root, with nothing writable, modes
`0500` and `0400`, and no extra entries. Every file must be byte for byte what
this Kettle wrote. If any check fails, the pane gets no plugin, Settings says
why, and the next reload writes the plugin again.

Claude Code refuses to start when its managed policy sets
`disableSideloadFlags` and `CLAUDE_CODE_PLUGIN_DIRS` names a directory, so
Kettle reads that policy where Claude Code does:
- `managed-settings.json` and the drop-ins in `managed-settings.d`, merged in
  order as Claude Code merges them, so the last to set the rule decides;
- the remote policy cached in the pane's Claude Code configuration directory,
  which is its `CLAUDE_CONFIG_DIR` or else `.claude` in its `HOME`;
- on macOS, the managed preferences, through `plutil`.

While any of these forbids plugins, or can't be read whole, new panes get no
plugin. So does a pane whose configuration directory Kettle can't place: a
relative `CLAUDE_CONFIG_DIR`, which Claude Code takes from wherever it
starts, or no home. Claude Code may use only the highest of these sources,
so Kettle can withhold the plugin where Claude Code would allow it. Kettle
doesn't see policy that Claude Code gets from a helper command or a
`--managed-settings` flag; if that forbids plugins, Claude Code says so at
start, and turning the setting off clears it.

Panes already open keep what they started with. Turning off the setting, or
agent previews, stops new panes getting the plugin at once. A Kettle running
from a translocated copy (macOS runs a quarantined app that was never moved
from where it was downloaded from a temporary path) offers no plugin, since
its path does not last.

To check it, in a new pane `echo $CLAUDE_CODE_PLUGIN_DIRS` names Kettle's
directory, and Claude Code's `/plugin` and `/mcp` list `kettle`. To remove
it, turn the setting off. The directory stays in Kettle's data directory;
delete it with `chmod -R u+w` and then `rm -r`.

### `kettle` on a pane's `PATH`

`kettle show`, `kettle mcp` and `kettle agent-setup` run in a pane by name.
With `add-kettle-to-path = auto` (the default) on macOS and Linux, a new pane
whose `PATH`, after the configured `env`, has no executable `kettle` in any
absolute entry gets the running Kettle's folder appended, after every entry,
so a `kettle` you installed yourself always wins. A translocated copy's
folder is never added, since it does not last: run Kettle from
`/Applications` first. An empty `PATH`, which means the working directory,
is left as it is, and `off` leaves the `PATH` as configured. A shell startup
file that sets `PATH` outright still replaces it.

### Codex's launch function

Codex gets Kettle's display server one launch at a time, through a shell
function you add yourself. `kettle agent-setup --print` prints it for the
shell `SHELL` names, or for `--shell bash`, `zsh` or `fish`, on macOS and
Linux. PowerShell is not offered: it drops a bare `--` before a function sees
its arguments, so no function there could pass them on exactly.

```sh
codex() {
  command '/Applications/kettle.app/Contents/MacOS/kettle' agent-setup --launch-codex -- "$@"
}
```

Review it, then add it to your shell's startup file. The palette's "Copy
agent setup commands" (`copy_agent_setup`) puts the same function, for the
shell new panes start, on the clipboard. Kettle edits no file and none of
Codex's configuration, and runs nothing to set it up. The function
hands its arguments to Kettle as they are; nothing in them is evaluated. In a
Kettle pane, with Codex CLI 0.159 or a later 0.x, an interactive session (a
fresh one, `codex resume` or `codex fork`) then starts with these, for that
launch only:
- `--no-daemon`, since a session on Codex's shared background server would
  not get this launch's server;
- `-c mcp_servers.kettle=…`: this Kettle's `mcp --display`, forwarding
  `KETTLE_PANE_ID` and `KETTLE_PID` (Codex passes a server only the
  variables it is told to) and enabling `kettle_show` alone, approved by its
  own name (`tools.kettle_show.approval_mode = "approve"`), never the server
  as a whole: it only puts media on the pane's shelf and returns no
  contents, and a Codex whose approval policy is `never` refuses every call
  that would ask, so without it nothing would show.

Kettle's options go right after `resume` or `fork`, or first, never after a
prompt or `--`, and `--no-daemon` is not added twice. Everything else runs
with its arguments unchanged:
- every other command (`exec`, `queue`, `mcp` and the rest);
- help and version;
- a `--remote` session and `--image`;
- any option Kettle doesn't know, an option's value given separately that
  looks like an option (`--cd -x`; an attached `--cd=-x` is unambiguous), and
  arguments that are not Unicode or more than the session takes, before `--`
  or after it;
- Codex outside a Kettle pane, or a version Kettle doesn't know, which it
  says.

Codex then sends media to the shelf of the pane it runs in. With Codex CLI
0.162 or newer in the 0.x line, supported launches
on macOS and Linux also add:
- `--codex-card-hook` to the server, and `kettle_card` to its enabled tools;
- a `PostToolUse` hook (`-c hooks.PostToolUse=…`) that, after each
  `kettle_show`, calls `kettle_card` with the call's `${tool_use_id}`, so the
  card prints under the call.
- `UserPromptSubmit` and `Stop` hooks using the hidden `kettle_agent_hook`.
  The prompt hook encourages relevant visual previews without requiring you
  to name the tool. It offers a private session inbox for finished user-facing
  visuals. At turn end the fallback shows at most one changed artifact from
  that inbox if the agent did not already show it. It checks 32 direct entries,
  accepts regular visual files up to 32 MiB and permits 128 render attempts
  per session. Unchanged failed files are not retried. Ordinary repository
  assets, scratch files and passing-test recordings are excluded; no repository
  watcher or transcript scraping is involved.

Codex adds that hook to your own hooks; it does not replace them. Codex runs
a new hook only after you trust it, so the first such launch opens Codex's
"Hooks need review" screen. "Review hooks" lets you trust Kettle's hook
alone; "Trust all and continue" trusts every hook waiting for review. Codex
saves that choice in its own configuration, and Kettle's hook stays the same
across launches and updates, so you are asked once. Kettle never trusts it
for you. Until it is trusted, media goes to the shelf alone. Codex 0.159
through 0.161 also get the shelf alone; an unsupported CLI major gets no
Kettle launch options. A launch that sets hooks itself with `-c hooks…` gets
the shelf alone, because its hooks
would replace Kettle's.

Hook trust applies to the exact hook definition. Adding these guidance and
fallback hooks therefore requires a new native Codex review even if you
trusted the earlier card hook. Kettle does not bypass that decision. Visual
guidance improves tool selection; it cannot guarantee every model chooses a
preview. The bounded fallback applies only to the explicit session inbox.

A session started this way does not show in `codex agents`. The function names the Kettle that
printed it, and a Kettle running from a translocated copy refuses to print
one. `kettle agent-setup --status` reports whether this shell reaches the
Kettle it runs in (found the strict way `kettle show` finds it) and whether
its agent previews are on, asked with an empty `show` that shows nothing;
what a Codex launch from it would get; whether Kettle defines the function
for you; and whether this pane started with Kettle's plugin for Claude Code,
or why not: Claude Code's managed policy on this machine forbids it (a
policy your organization manages remotely is not visible to Kettle), or
this Kettle cannot offer it, running from a translocated copy.
`--uninstall` prints how to remove the function. Both say that Codex and
Claude Code still write their usual history and session files, and that
Claude Code keeps data for a plugin it loads: Kettle writes none of their
settings or startup files, which is not the same as nothing written.

### agy's native plugin

Enable **Agent previews** and **agy previews**, then run:

```sh
kettle agent-setup --agent agy --print
kettle agent-setup --agent agy --install
kettle agent-setup --agent agy --status
```

The first command prints the native installation command for inspection. The
second installs Kettle's private, checked plugin through `agy plugin install`;
it refuses to replace any existing plugin named `kettle`. The third reports
whether agy previews are available. Requires agy 1.4.2 or newer within 1.x.
Start a new agy session in a Kettle pane afterwards. `--uninstall` prints how
to remove the plugin; `--shell` and `--form` do not apply to agy.

Native `PreInvocation` guidance encourages relevant `kettle_show` calls.
On macOS, successful native writes or edits of explicit visual artifacts
directly inside agy's artifact directory also publish to the media shelf.
Native CLI writes must mark the artifact as user-facing; ordinary file writes
and edits outside that directory are excluded. Edits retain the native
sidecar's user-facing flag; missing or invalid metadata grants no preview.
This fallback requires the nearest Google-signed agy ancestor to own foreground
terminal input and use a recognized interactive launch. Native agy redirects
stdout and stderr to its log even in the TUI. Print sessions, subcommands and
unknown launch options do not publish automatically; a nested print process
cannot borrow the outer TUI's terminal ownership.
Only regular visual files up to 32 MiB qualify, and hook input is capped at
1 MiB. Stable file/page keys keep MCP and automatic delivery on one shelf item.
The display-only MCP adapter also supports Linux; automatic hook delivery
currently requires macOS provenance checks.

The adapter checks the running Kettle instance before every display. Its
integration switch follows that instance's active profile or `--config` file,
including live changes; another window's default config does not decide it.
`--status` reports whether previews are available to the calling process.

agy already renders Mermaid through its own artifact UI. Its native
`PostToolUse` response accepts no Kettle inline card output, so this integration
uses the media shelf. Neither delivery nor a tool receipt proves the agent
visually inspected a preview. To disable it immediately, turn off agy previews;
to remove registration, run `agy plugin uninstall kettle`. Kettle leaves
native authentication and unrelated plugins alone.

### Linux card launches

Linux cards use an explicit Kettle launch, not a vendor signature. Kettle
holds the native executable, checks its running process and parent, and binds
it to the pane's original process generation. Moving the tab keeps that
binding; closing the agent or restarting its pane invalidates it. Codex's
native install and `npm install -g @openai/codex` are supported; files a
user's own private group may write (Ubuntu's default umask 002) count as the
user's. Unknown
release lines, executable layouts and invocation forms get no card scope.

On Linux, Claude Code previews also offer a `claude` function in new zsh and
fish panes. For another shell, review `kettle agent-setup --print --agent
claude --shell bash`. It forwards arguments unchanged and respects the
existing plugin policy. The function calls `kettle agent-setup --launch-claude`,
which gives card scope to supported launches that stay interactive in this
pane with plugin hooks on. The flag groups match Claude Code 2.1.316's
`claude --help`:

- Switches: `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`,
  `--ide`, `--chrome`, `--no-chrome`,
  `--disable-slash-commands`, `--ax-screen-reader`, `--brief`,
  `--exclude-dynamic-system-prompt-sections`, `--continue` (`-c`),
  `--fork-session`, and `--verbose`.
- One-value options: `--model`, `--effort`, `--permission-mode`, `--agent`,
  `--agents`, `--name` (`-n`), `--session-id`, `--settings`, `--setting-sources`,
  `--system-prompt`, `--append-system-prompt`, `--plugin-dir`, `--plugin-url`,
  `--debug-file`, `--autocompact`, `--fallback-model`, `--system-prompt-snapshot`,
  and `--remote-control-session-name-prefix`.
- Optional-value options: `--resume` (`-r`), `--debug` (`-d`), `--worktree` (`-w`),
  `--remote-control`, `--from-pr`, and `--prompt-suggestions`. These consume the
  next argument when it is empty, a lone `-`, or does not start with `-`.
- Multi-value options: `--add-dir`, `--allowedTools` (`--allowed-tools`),
  `--disallowedTools` (`--disallowed-tools`), `--mcp-config`, `--tools`,
  `--betas`, and `--file`. These require a value and consume every following
  argument that does not start with `-`. Put `--` before a prompt after one,
  as Claude Code requires: `claude --add-dir ../shared -- "explain this code"`.

Like Claude Code, Kettle reads an empty string or a lone `-` as a value, not as
an option.

Print mode and its options, help and version output, subcommands, and unknown
options get no card scope. Neither do background, remote, or tmux forms
(`--bg`, `--background`, `--cloud`, `--environment`, `--desktop`, `--teleport`,
`--tmux`), `--bare` and `--safe-mode`, which turn off plugin hooks so
`kettle_card` cannot run, or `--strict-mcp-config`, which makes Claude Code
ignore every MCP server but its own `--mcp-config`, Kettle's plugin's included,
so `kettle_show` does not exist (checked on Claude Code 2.1.317). Missing values, extra prompts, and non-Unicode
arguments also get no card scope. Both stdin and stdout must be terminals.

On Linux, when an otherwise eligible Claude Code launch in a Kettle pane
gets no card scope, the launcher prints one line to stderr before starting
Claude Code. Codex uses the same notice when its native card preparation
fails, with `Codex` in place of `Claude Code`:

```text
kettle agent-setup: starting Claude Code without Kettle cards: ...; images and diagrams will go to the media shelf.
```

The reasons are fixed text. Claude Code's argument refusals use:

- `Kettle does not know --<option>`, for a plain long option name of at most
  40 characters, including `--`, using lower case letters, digits and `-`;
- `Kettle does not know one of its options`, for short, unusual or overlong
  unknown options;
- `this launch turns off plugin hooks`, for `--bare` or `--safe-mode`;
- `this launch ignores the MCP server Kettle's plugin provides`, for
  `--strict-mcp-config`.

Version and card preparation failures use:

- `Kettle could not read its version`;
- `Kettle gives no cards to this version`;
- `Kettle could not check the executable it would start`;
- `Kettle's display server did not answer`;
- `Kettle declined the launch; check that agent previews and this agent's previews are on in Settings`.

These notices never include argument values, prompts, paths, versions, pids
or environment values. An unknown option before `-p`, `--help` or another
option that rules out an interactive session in this pane gets no notice.
Invocations classified as print mode, subcommands, help or version output,
detached sessions, or malformed arguments get no cardless notice, even after
a `--bare`, `--safe-mode` or `--strict-mcp-config` flag. Non-terminal Claude
Code runs get no cardless notice. Neither does Claude Code in a pane without
Kettle's plugin or with plugins forbidden by policy. Claude Code may redraw
over the line. When `kettle_show` remains
available, items still reach the media shelf; `--strict-mcp-config` hides the
plugin's server entirely.

Codex currently uses the older "this Codex CLI is not one Kettle knows"
warning if its version cannot be read or is unsupported. Codex 0.159 through
0.161 and launches that set their own hooks get the shelf without a cardless
notice. If the held executable changes after registration, Codex falls back
to a plain launch without that notice. Non-terminal Codex launches on Linux
skip native card preparation but can still receive the display server.
On macOS, Codex does not gate its display-server or hook options on terminal
stdin and stdout.

Cards support Codex 0.162 or newer within 0.x, and native Claude
Code 2.1.280 or newer within 2.x. A new major version needs a compatibility
review. These minimum versions describe compatibility, not vendor authenticity.

Support ranges and verification are separate. The offline fixture exercises
Codex 0.162.0 and 0.163.0 and Claude Code 2.1.280 and 2.1.303. It simulates
their hook output and does not establish official-client acceptance. A later
client can change its metadata or printed hook layout even within a supported
major version. That can prevent the inline card from appearing; the item stays
on the media shelf. Kettle does not automatically detect a client that fails
to print a recognizable card.

The hook retrieves each card once through its own display connection with a
five-second permit. Neither the permit nor card text enters the model's
receipt, terminal diagnostics or screen reads. Launch housekeeping grants no
screen reading or input control. macOS keeps its existing signature checks.

### Launcher interface

The launcher is a stable interface for wrappers, and both launch flags appear
in `kettle agent-setup --help`:

```sh
kettle agent-setup --launch-codex -- ARGS
kettle agent-setup --launch-claude -- ARGS
```

Arguments after `--` reach the agent unchanged, including empty arguments and
literal `--` arguments. The environment passes through, so an account wrapper
can set `CODEX_HOME` or another variable before calling the launcher. The
command's exit status is the agent's, or 127 if the agent cannot start. Use
the same absolute Kettle executable that the printed function names.

Outside a Kettle pane, the launcher just runs the agent. Print mode,
subcommands other than Codex's interactive `resume` and `fork`, help and
version, and launch forms it does not understand also pass through. Claude
Code needs terminal stdin and stdout for card admission; Codex's non-terminal
behavior is described above. Claude Code's card launcher is Linux-only today.
On macOS, only Codex uses launcher card admission; Claude Code keeps its
existing plugin and signature checks, and `--launch-claude` runs it plainly.

### Wrapping your own claude or codex function

Kettle leaves your own function in place. Aliases and fish abbreviations
expand command text before function lookup; they can still reach Kettle's
function and do not count as your own function.
If a Codex wrapper ends in `command codex`, it bypasses Kettle's launcher and
gets no Kettle display server at all, so `kettle_show` is unavailable through
this integration. On Linux, a Claude Code wrapper ending in `command claude`
still gets `kettle_show` through the plugin, if offered, but items go to the
media shelf alone. Sessions moved into Claude Code's background daemon
cannot be traced to a pane and stay shelf-only whatever the wrapper. There
is no launcher fix for those sessions.

To keep an account wrapper's environment and reach the launcher, print a form
for your own startup files:

```sh
kettle agent-setup --print --agent codex --shell bash --form wrapper
kettle agent-setup --print --agent claude --shell zsh --form wrapper
```

The syntax is `--print --agent claude|codex [--shell bash|zsh|fish] --form
function|wrapper|entry`. Choose one value from each list. Without `--shell`,
the function forms use the shell `SHELL` names. `function` is the unchanged
default. `wrapper` embeds the absolute Kettle path and includes a comment
showing where account environment variables go before both commands. It
checks `KETTLE_PANE_ID` and that Kettle is executable, calls the launcher when
both checks pass, and runs the plain command otherwise. These forms do not
apply to agy. Kettle never edits your startup files or agent configuration.

Source a function or wrapper with the shell selected by `--shell`; the bash
forms use bash function syntax. The bash and zsh declarations preserve an
existing alias without expanding it while defining the function. That alias
still takes precedence when you type its name; remove it yourself or use
`\codex` or `\claude` to invoke the function without alias expansion.

For example, this bash or zsh profile wrapper takes the profile as its first
argument. Replace `/absolute/path/to/kettle` with the path in your printed
wrapper, and run it as `prodex work [ARGS...]`:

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
script instead of a shell function. It needs no `--shell`, uses the same pane
and executable checks, and `exec`s either the launcher or the plain agent.
The known integration point is ccx's `realClaudePath` setting, or its
`CAS_REAL_CLAUDE_PATH` environment variable.

This ccx recipe was verified on Ubuntu 26.04.1 with ccx 2.6.26 and Claude
Code 2.1.317 on 2026-11-03, using a private profile and Xvfb. A real
`kettle_show` call returned `delivery: "card"` without `card_reason` and
rendered one inline SVG card through ccx's separate PTY. See the
[acceptance scope](testing/acceptance.md#ccx-entry-script-acceptance) before testing another
version. Try the recipe in a throwaway profile first.

The script must be user-owned and not writable by others. It refuses to run
with exit status 2 and a stderr message when named `claude` or `codex`, since its fallback could call itself.
It must not sit in a `PATH` directory under either name.
Use a directory you own that others cannot write:

```sh
mkdir -p "$HOME/.local/libexec/kettle-agent"
chmod 700 "$HOME/.local/libexec/kettle-agent"
kettle agent-setup --print --agent claude --form entry > "$HOME/.local/libexec/kettle-agent/claude-entry"
chmod 700 "$HOME/.local/libexec/kettle-agent/claude-entry"
CAS_REAL_CLAUDE_PATH="$HOME/.local/libexec/kettle-agent/claude-entry" ccx run
```

Alternatively, set `realClaudePath` to that script's absolute path in the
throwaway profile. A wrapper still has to reach the launcher with an eligible
interactive session to get cards.

ccx also invokes the entry script for non-session calls, including version,
authentication-status, and print probes; these use the plain-agent fallback.
Kettle's `version_of` check resolves `claude` from `PATH`, while ccx uses
`realClaudePath` to start the entry script. Those paths can differ: keep the
intended native Claude installation on `PATH`, and give ccx the entry script's
absolute path. The tested launch was accepted with ccx's Node process between
the pane shell and Claude; ccx's separate PTY did not prevent the card.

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

With `agent-display-codex` (Settings → Agents → Codex previews; off by
default, and it needs agent previews), the zsh or fish a new pane starts
defines the same function itself, so there is nothing to add. On Linux,
Claude Code previews independently enable the `claude` function too:
- zsh: Kettle writes a `.zshenv`, read-only, into its own data directory
  (`~/Library/Application Support/kettle/agent-shell/codex-shell-<hash>` on
  macOS, `$XDG_DATA_HOME/kettle/agent-shell/` or `~/.local/share/kettle/agent-shell/`
  elsewhere), checks it before every new pane as it does the Claude Code
  plugin, and points zsh at it by borrowing `ZDOTDIR`. The file puts
  `ZDOTDIR` back exactly as it was, set, empty or unset, then runs your
  `.zshenv` from where zsh would have found it, and zsh reads the rest of
  your startup files from there, as always. Just before the first prompt,
  after all of them, it defines `codex` unless you have one. One difference
  remains: while your `.zshenv` runs, `$0` is its path, as for any file zsh
  sources.
- fish: Kettle starts it with `-C` and code that runs after your
  configuration and defines `codex` unless you have one. Nothing is
  borrowed, so your configuration sees what it would without Kettle.

Your own startup files run once each, in their usual order. A `codex` or
`claude` function you define or can autoload still wins. Aliases and fish
abbreviations do not count as your own function. A fish abbreviation does
not suppress Kettle's function. When zsh defines Kettle's function and an
alias of that name exists, the launch is not checked: Kettle cannot know
whether the expanded alias reaches the function.
`kettle agent-setup --status` reports this in a Kettle pane with `Codex launch:`
and `Claude Code launch:` lines. Each uses fixed wording for Kettle's function,
your own function, or a launch that was not checked. For Codex on either platform
and Claude on Linux,
with `<name>` replaced by `codex` or `claude`, the wording is:

| State | Launch text |
|---|---|
| Kettle's function | `Kettle's <name> function starts it, through agent-setup --launch-<name>` |
| Your own command | `your own <name> function runs first; it gets cards only if it ends in Kettle's launcher` |
| Not checked | `not checked (only zsh and fish panes Kettle started are, and an alias is not); a function of your own gets cards only if it ends in Kettle's launcher` |

On macOS, Claude's own-function line instead says `your own claude function runs
first; macOS checks Claude's signature for cards`. Its unchecked line keeps the
`not checked` prefix and says `macOS checks Claude's signature for cards`.

The last two launcher-advice lines append `; kettle agent-setup --print --agent <name> --form wrapper
prints one that ends in Kettle's launcher`. Codex's `Delivery:` line for your
own command says
`none unless your own codex function ends in Kettle's launcher (see Codex launch)`.
See the [wrapper guide](#wrapping-your-own-claude-or-codex-function).

The one-shot startup hook sets `KETTLE_OWN_CLAUDE` and `KETTLE_OWN_CODEX` for
the integrations offered: `0:<pid>` when Kettle defined the function, or
`1:<pid>` when your defined or autoloadable function wins. The PID is the
defining shell's own decimal PID (`$$` in zsh, `$fish_pid` in fish). When zsh
defines Kettle's function under an alias, it exports an empty value instead.
The hook adds no per-prompt cost. These are forgeable hints used only to choose
status text, never for card admission; status never prints their raw values.
Only an exact `0:<pid>` or `1:<pid>` matching the status command's parent shell
PID is checked. Missing, empty, bare `0`/`1`, malformed or non-Unicode values,
including PIDs with leading zeros or signs, mean not checked. New panes strip
inherited values before their startup hooks run. Only zsh and fish panes
Kettle starts are checked. Bash uses printed functions only; nested shells
and shells started with arguments are not checked. A child shell can inherit
the exported hint, but its different PID makes status read it as not checked.
Status does not inspect function bodies or track later changes to your functions.

In zsh the definition waits in
`precmd_functions`, so a `.zshrc` that replaces that list outright gets no
`codex` from Kettle. A system `zshenv` (`/etc/zshenv`, `/etc/zsh/zshenv`, or
the `etc/zshenv` of the prefix zsh is installed under) runs before Kettle's
file. One whose code names `ZDOTDIR` would find Kettle's directory there, and
one that names the `RCS` option may stop zsh reading Kettle's file at all, so
Kettle leaves that zsh alone (comment lines don't count), and `kettle agent-setup --status` names the
file. Only the shell a pane starts gets it: your login shell, or a `zsh` or
`fish` command with no arguments of its own, found the way the pane finds
the shell it runs. Bash, a shell given arguments, and a shell started from the pane's
shell do not; add the printed function there. Kettle writes none of your startup files and none of Codex's
configuration. Turning it off applies to new panes: one already open keeps
its function until it closes, or until `unset -f codex` (`functions --erase
codex` in fish) removes it.

### Protocol revisions

The server is **dual-era**. MCP 2026-07-28 removed the `initialize` handshake
from the protocol *core* — not only from the HTTP transport — so a client on
that revision sends no handshake and carries its version, identity and
capabilities in every request's `_meta`. That revision's compatibility matrix
scores a modern client against a handshake-only server as **Fails**, so kettle
answers both eras on the same stdio process:

| the client opens with | kettle serves |
|---|---|
| `_meta["io.modelcontextprotocol/protocolVersion"]` | `2026-07-28`, statelessly — no handshake, results carry `resultType` and `serverInfo`, and `server/discover` and `tools/list` say how long a client may reuse them (`ttlMs`, `cacheScope`) |
| `initialize` | the negotiated legacy revision (`2025-11-25`, or `2025-06-18`) |
| `server/discover` | either — it is also the stdio probe a dual-era client uses to tell the two apart |

The two eras negotiate differently, and conflating them breaks one of them. A
**modern** request declaring a version kettle does not speak is refused with
`UnsupportedProtocolVersion` (`-32022`) naming the versions it does, so the
client can retry. A **legacy** `initialize` is not refused: 2025-11-25 requires
the server to "respond with another protocol version it supports", and the
client disconnects if it cannot speak that.

Tools: `kettle_run` (headless one-shot — needs no running kettle),
`kettle_list_panes`, `kettle_read_screen`, `kettle_read_cells`,
`kettle_ui_geometry`, `kettle_screenshot`, `kettle_send_text`,
`kettle_send_keys`, `kettle_dispatch_ui_key`, `kettle_send_mouse`, `kettle_resize_window`,
`kettle_perform_action`, `kettle_wait_for`, `kettle_run_command` (these drive a
running kettle, so start it with `kettle --agent-server full`). When no server
is found, the control-backed tools return an actionable error pointing at
`--agent-server`.

For Search automation, call `kettle_perform_action` with `start_search`, then
send individual character/chord tokens through `kettle_dispatch_ui_key` and
observe `kettle_ui_geometry`. The diagnostic object reports the target pane,
bar/reserved-row geometry, each control rectangle and focus state, status,
match/truncation booleans, active match pixel rectangles, Wrap,
Smart/Match/Ignore, and Invert. It intentionally
does **not** return the query or matched terminal text; screenshots and
`read_cells` are the evidence for highlight placement. A **Results limited**
status or `visible_truncated = true` is not a definitive
first/last/no-match verdict; an ordinary exact work-budget continuation remains
**Searching** instead. **Pattern too complex** is a distinct compile status for
a syntactically valid expression beyond the bounded engine budget. This
separation also lets a probe run while tmux,
AstroNvim, Codex CLI, or Claude Code CLI owns the pane without corrupting that
program's input stream.

The control surface also exposes `screenshot`, which saves a live PNG using the
same offscreen-scene readback path as the UI screenshot action, so capture does
not depend on the target window having a compositor drawable. A target the
window backend reports as minimized, explicitly hidden, or not-yet-shown is
rejected rather than leaving a request pending until restore. Wayland cannot
report visibility/minimization, so its bounded control timeout remains the
fallback. Timeout and final publication are one atomic race: cancellation wins
without a file, or Kettle reports the already-committed result. PNG bytes are
written to an owner-only sibling and atomically linked or no-replace-renamed
into the requested leaf only after commit, so readers never observe a partial
destination. A post-publication durability or cleanup failure explicitly says
the destination may exist and must be inspected before retry. It requires
`agent-server=full` because it writes to the filesystem; by default it captures
the focused pane crop, and `--json '{"full_window":true}'` captures the whole
window. Supplying `crop_x`, `crop_y`, `crop_width`, and `crop_height` together
captures only that window-relative physical-pixel region; it cannot be combined
with `pane` or `full_window=true`. The renderer crops the GPU readback before
any PNG bytes are persisted. An explicit `path` must name a new leaf beneath an already-existing
parent; Kettle creates it owner-only and never overwrites or follows an existing
leaf. Omitting `path` uses Kettle's private diagnostics location and its stricter
verified-ancestor policy.

`kettle_run` accepts at most 512 columns and 512 rows (defaults 80 by 24).
Oversized dimensions return a tool error before a PTY or terminal is created.

`kettle mcp --self-test` runs an in-process handshake + `tools/list` + one
`kettle_run`, for CI.

A `2026-07-28` client sends no handshake. A legacy `2025-11-25` or compatible
`2025-06-18` client must send `initialize`, wait for its response, then send the
exact `notifications/initialized` notification before calling tools. Tool calls
run on four workers behind a 16-request queue; `ping` remains available during
the initialization handshake. Unknown tools and malformed `tools/call`
envelopes return JSON-RPC `-32602`; execution/input failures from a known tool
remain MCP tool errors. `notifications/cancelled` marks queued or running
requests cancelled, promptly terminates a running `kettle_run` child or stops a
control-server wait, and emits no response for that cancelled request as
required by MCP.
JSON-RPC input is capped at 1 MiB per line, output at 768 KiB, and tool text at
512 KiB. Tool text is truncated further when JSON escaping would otherwise
exceed the encoded response cap. Stdout contains protocol messages only.

## Local Smoke Checks

Two optional scripts cover the agent workflows that depend on tools installed on
the developer's machine, so they are intentionally not CI gates:

```sh
scripts/check-agent-cli-smoke.sh
# Resolver/quoting regression fixtures only (no installed agents required):
scripts/check-agent-cli-smoke.sh --self-test
```

Always verifies Kettle's own non-interactive agent path first: `kettle exec`
PTY environment (`TERM=xterm-256color`, `COLORTERM=truecolor`), `kettle exec
--json` output events, and `kettle mcp --self-test`. Then it runs Codex CLI,
Claude Code CLI, clean Neovim, and configured Neovim/AstroNvim version, help,
or command-path probes through `kettle exec` when those commands are present on
`PATH`; missing optional tools are reported as skips. The Codex help probe also
pins the `--image <FILE>` initial-attachment option. This smoke does not drive
either client's interactive composer, populate a clipboard, inject a paste key,
or assert an attachment UI state. On Windows under Git Bash, extensionless npm
POSIX shims are never passed directly to `CreateProcessW`; the smoke resolves
the adjacent `.cmd` launcher through `cmd.exe /d /s /c`. Its self-test pins
that choice with deliberately unusable extensionless shadow files.

```sh
just live-render-smoke
```

Starts a real Kettle window with `text-renderer = grid`, captures several live
screenshots through `kettle ctl screenshot`, and fails if cursor blink changes a
broad region instead of a cursor-sized box. The script also draws a high-contrast
prompt-shaped `➜  ~ KETTLE_LIVE_RENDER_SMOKE` marker and rejects blank or
mostly-empty screenshot frames, so the rendered PNGs must prove that normal
prompt glyphs remain visible across blink phases. This needs a visible
X11/Wayland desktop session or an unlocked macOS Aqua session. The shared
preflight fails nonzero when no usable GUI session exists; on macOS it also
wakes an unlocked display before Kettle starts.

```sh
just agent-tui-smoke
```

Starts a real grid-renderer Kettle window in explicit `native` shell mode with
deterministic non-rc Bash on Linux and macOS. The
recipe asks Cargo to build and report the current checkout's exact release
executable (including a custom `CARGO_TARGET_DIR` or configured target triple),
and fails nonzero instead of reporting success when the graphical session is
missing or locked. On macOS the preflight wakes an unlocked display before the
window starts. Through `kettle ctl` it then drives a shell marker, optional
Codex CLI and Claude Code CLI `--version` probes plus `codex exec --help` /
`claude --print --help` output captures, and a prompt-shaped `➜  ~` marker.
When `tmux` is installed it drives tmux attach/send/capture, including a
build-capability-gated SIXEL render on tmux 3.4 or newer built with
`--enable-sixel`. It also drives clean/configured Neovim/AstroNvim marker
buffers plus clean and configured Neovim vertical-split workflow states.
The awaited editor text is assembled from
separate halves inside Vimscript and never appears literally in the typed shell
command, so shell command echo cannot pass an editor-state probe. Set
`KETTLE_AGENT_AUTH_SMOKE=1` to also
run serialized real authenticated `codex exec` / `claude --print` marker prompts inside
the Kettle pane. A probe passes only when the child exits zero and emits the
exact response inside its generated output frame, so command echo and a stale
`$LASTEXITCODE` cannot create a false success. Use
`KETTLE_AGENT_AUTH_SMOKE=strict` when missing or expired external credentials
should fail the run. It saves PNG screenshots,
`read_screen`, `read_cells`, and
`analysis.json` under `target/diagnostics/agent-tui-*`. Explicit `--out-dir`
overrides that location. The harness fails if a captured state is blank
or lacks visible terminal cells. Missing optional CLIs/tools are reported as skips;
the shell and prompt-shaped states always run. After a successful authenticated
Claude marker prompt on Linux or macOS, the harness also launches an interactive
`CLAUDE_CODE_NO_FLICKER=1 claude` REPL in this repository and sends `/diff` at
narrow and wide window sizes. It captures `claude-diff-panel-narrow` and
`claude-diff-panel-wide` states to check the width-dependent refusal and panel.
A missing REPL prompt, including login, repository-trust or first-run dialogs,
produces a captured `claude-diff-panel-no-repl` skip; the harness does not answer
those dialogs. Strict auth mode fails if this probe skips or fails, even when
the marker prompt passed. These probes do not test interactive image-paste shortcuts. When tmux is
available, the run also writes `tmux.png`, `tmux.screen.json`, and `tmux.cells.json`. A
compile-capable tmux with nonzero cell-pixel geometry additionally produces
`tmux-sixel.png` and pixel evidence. Zero geometry produces a captured
`tmux-sixel-fallback` state but remains an explicit render skip; an older,
disabled, or unverified tmux build is skipped before the fixture.

```sh
just interaction-smoke --isolated-clipboard
```

Run this on a disposable desktop with an isolated clipboard. The option
acknowledges that setup; it does not create isolation.

Starts a real grid-renderer Kettle window and drives broader UI states through
`kettle ctl`: multiline text entry, scrollback wheel movement, tab-bar `+`
creation, local selection drag, an exact 141-line
Shift+Home/Shift+End/Shift+click selection and copy action, right-click
context-menu opening, and screenshot capture. It also clicks the `Split Right`
context-menu row and verifies a new
pane, resizes the split window and verifies the focused pane grid changes, then
emits OSC 777 from the live pane and verifies the subscribed `kettle ctl events`
stream receives a `protocol_notification` event with the expected title/body. It saves
PNG screenshots, `read_screen`, `read_cells`, `ui_geometry`, and `analysis.json`
plus `notification-events.jsonl` under `target/diagnostics/interaction-*`, and
fails if scrollback text does not follow the visible viewport, if captures are
blank, if the tab count does not increase, if selection drag does not visibly
change content pixels, if the context menu lacks a dispatchable `Split Right`
row, if that row does not create a split pane, if resize does not update the
surface/grid and resize-overlay geometry, or if the OSC notification is not
broadcast on the event stream.

```sh
just tabbar-click-smoke
```

Starts a real Kettle window, creates three tabs by clicking the `+` button via
`send_mouse`, presses a tab, and captures full-window PNGs plus `ui_geometry`
JSON under `target/diagnostics/tabbar-click-*`. The guard asserts a plain tab
click is only armed before movement and does not show the drag ghost/highlight.
It also diffs the tab-bar pixels and fails if the press changes pixels outside
the old/new active tab rectangles, catching the misaligned rectangle artifact
directly. The geometry uses `rect` as the single source for active fill,
hit-testing, drag targeting, and tab-title budget.

```sh
just tab-title-smoke
```

Starts a real Kettle window, emits OSC 7 plus an Oh My Zsh-style truncated tab
title such as `..PI-1/platform`, and asserts `list_panes`, `list_tabs`, and
`ui_geometry` agree: raw pane title remains observable, cwd metadata is surfaced,
and a wide tab's `fitted_title` recovers the full cwd path. Artifacts are saved
under `target/diagnostics/tab-title-*`.

```sh
just split-titlebar-smoke
```

Starts real Kettle windows with top- and bottom-positioned pane titlebars,
emits authoritative cwd metadata plus a truncated shell title, and creates a
split in each. The smoke checks `list_panes`/`ui_geometry.pane_titlebars`, the
title-position-aware PTY grid edge, full-path-or-leaf fitting, and exact
configured focused/transmit, receiving, and inactive colors in captured PNGs.
Sampling stays in the title label's leading blank cell and the adjacent
grid-side padding, avoiding text, icon, and border/accent pixels. Per-position
screenshots/geometry and aggregate `analysis.json` are saved under the private
Windows diagnostic root (or the selected platform diagnostic root) in a
`split-titlebar-*` directory.

```sh
just zoom-keybind-smoke
```

Starts a real Kettle window and uses `dispatch_keybind` to exercise the same
app-keybind resolver as real keyboard input for Ubuntu-style physical
plus/minus/reset key events. It asserts `ui_geometry.cell.font_size`
increments, decrements, and resets, and saves dispatch/geometry artifacts under
`target/diagnostics/zoom-keybind-*`.

```sh
just alt-arrow-zoom-smoke
```

Starts a real Kettle window and drives the adaptive `Alt+Arrow` decision through
`dispatch_keybind`: a single pane, the outer edge of a split, and a zoomed
split (`toggle_zoom` and `scaled_zoom`) must all answer
`terminal_fallthrough: true` without moving focus, while a visible neighbour
dispatches `FocusLeft`/`FocusRight`. On macOS it only proves Option+Arrow stays
unbound. Artifacts land under `target/diagnostics/alt-arrow-zoom-*`.

```sh
just color-scheme-smoke
```

Runs a recorder in a real Kettle window that turns on DEC mode 2031 and asks
for the colour scheme (`CSI ? 996 n`), which must answer dark for a dark theme.
Each `toggle_light_dark` must then reach it as `CSI ? 997 ; 2 n` or `; 1 n`,
once per flip. Artifacts land under `target/diagnostics/color-scheme-*`.

```sh
just program-keys-smoke
```

Splits a real Kettle window and runs a byte recorder in the new pane that
takes the keyboard the way Codex does (the alternate screen and kitty flags).
`dispatch_keybind` must answer `terminal_fallthrough: true` for `Shift+Left`,
and on macOS a real `Shift+Left` press must reach the recorder as `ESC [1;2D`
without moving the split. Once the recorder drops both modes, `Shift+Left`
must resize the split again and send it nothing. Artifacts, including the
recorded bytes, land under `target/diagnostics/program-keys-*`.

```sh
just underline-scroll-smoke
```

Builds a temporary git fixture and, when `svn`/`svnadmin` are installed, a
temporary SVN fixture. It opens an underlined sentinel block, POSIX and
Windows-style path sentinels, plus `git diff --color=always |
delta --paging=never` and optional `svn diff | delta` output inside `less -R`,
drives repeated down/up `j`/`k` input, and saves PNG frames, `read_cells`
snapshots, per-frame `ui_geometry` with renderer cell metrics, and
`analysis.json` under `target/diagnostics/underline-scroll-*` for frame-by-frame
underline analysis. The smoke parses the PNGs with Python stdlib, records which
delta fixtures were active, and records per-row pixel hit counts for SGR
underlined rows, neighboring plain rows, and autodetected `/` and `\` path
overlay underlines, so a delayed underline draw fails as an alignment/leak
error, not just as a missing terminal attribute. Its config sets
`link-underline = always`, because detected paths draw no resting underline
by default.
`just tabbar-click-smoke` runs `scripts/check-tabbar-click-smoke.sh` and
`just underline-scroll-smoke` runs `scripts/check-live-ui-smoke.py`. Both
recipes are Unix-only, so WSL runs them and native Windows has neither.

```sh
just linux-perf
```

Runs the Linux Hyperfine peer gate when `terminator` and `ghostty` are installed
(`alacritty` is included when present). It builds the release binary, launches
each terminal for a `/bin/true` startup probe, a ~4 MiB ASCII flood probe, and a
35k-line SGR/underline flood probe, then fails if Kettle does not beat
Terminator or stay within 10% of Ghostty on each.
This is also desktop-local because it opens real GUI terminal windows.

## Security & threat model

- **Off by default.** No server, no socket, no registry entry unless you opt in
  with `agent-server` or `agent-display`.
- **Local only and mutually authenticated to the documented boundary.** The
  transport is a Unix domain socket (mode `0600`) or a Windows named pipe with
  an exact token-user owner and protected DACL. Servers verify connecting
  process credentials; clients verify the peer uid/pipe owner before sending.
  There is **no TCP** at this layer. The protection boundary is the exact same
  local OS user — identical to the trust granted to that user's other
  processes.
- **Capability split.** `read-only` cannot send keystrokes, run commands, or
  write screenshot files; only `full` can. Display-only cannot read the screen,
  geometry, state or events either. One admission gate on each connection
  thread checks every request's capability before any dispatch, parameter
  check or wait, and the App dispatches only admitted requests (drift-guard
  tests pin both).
- **Media lands only where its sender runs.** `show` routes by the caller's
  process ancestry, or for an unplaced caller by full control's pane or the
  caller's own environment, labeled unverified with the executable and pid
  the kernel names and, on macOS, the signer it validates. Never the focused pane, never another Kettle, and never
  anything opened on screen by a push.
- **Kettle's Claude Code plugin is opt-in and checked per pane.** It is
  offered only while `agent-display-claude-code` and agent previews are on,
  from a read-only directory Kettle checks before every new pane, and never
  while Claude Code's managed policy forbids plugins from the environment.
- **Terminal-wide, not per-client.** Once enabled, every same-user client gets
  the selected mode across all windows in the process without an additional
  prompt, pairing token, or per-client capability grant.
- **Audit coverage.** Connection opens and closes and selected methods are
  logged; the normal log is not a complete mutation audit. When the dev-record
  recorder is active, each dispatched agent request other than an internal
  probe is annotated in the `.cast` trace as an `m` marker
  (`kettle:agent <method> conn=N`).

If you don't want any of this, do nothing — it stays off.

## Future work

- Re-hosting the server on the `kettle-muxd` session daemon
  ([MUX-SERVER-DESIGN.md](MUX-SERVER-DESIGN.md)) — clients are unaffected.
- An "agent waiting for input" surfacing (the command-notify plumbing already
  exists).
